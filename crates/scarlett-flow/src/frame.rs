#![forbid(unsafe_code)]

use crate::ids::SlotId;
use crate::value::SlotCell;

const MAX_FRAME_SLOTS: usize = 65_535;

const _: () = assert!(MAX_FRAME_SLOTS < usize::MAX);
const _: () = assert!(MAX_FRAME_SLOTS.checked_add(1).is_some());
const _: () = assert!(MAX_FRAME_SLOTS > 0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    cells: Box<[SlotCell]>,
}

impl Frame {
    pub fn new(slots: usize) -> Result<Self, String> {
        if slots > MAX_FRAME_SLOTS {
            return Err("frame slot limit exceeded".to_owned());
        }
        assert!(slots <= MAX_FRAME_SLOTS);
        assert!(slots < usize::MAX);
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(slots)
            .map_err(|_| "frame allocation failed".to_owned())?;
        cells.resize_with(slots, SlotCell::empty);
        assert_eq!(cells.len(), slots);
        let boxed = cells.into_boxed_slice();
        assert_eq!(boxed.len(), slots);
        Ok(Self { cells: boxed })
    }

    pub fn reset(&mut self) {
        let expected = self.cells.len();
        for cell in &mut self.cells {
            *cell = SlotCell::empty();
        }
        assert_eq!(self.cells.len(), expected);
        assert!(self.cells.iter().all(|cell| !cell.is_initialized()));
    }

    #[must_use]
    pub fn len(&self) -> usize {
        let length = self.cells.len();
        assert!(length <= MAX_FRAME_SLOTS);
        length
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    #[must_use]
    pub fn read(&self, slot: SlotId) -> Option<&SlotCell> {
        self.cells.get(slot.as_usize())
    }

    pub fn write(&mut self, slot: SlotId, cell: SlotCell) -> Result<(), String> {
        let Some(destination) = self.cells.get_mut(slot.as_usize()) else {
            return Err("slot out of bounds".to_owned());
        };
        *destination = cell;
        assert!(self.read(slot).is_some());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{SlotValue, Taint};

    #[test]
    fn new_frame_has_empty_slots() -> Result<(), String> {
        let frame = Frame::new(3).map_err(|_| "allocation")?;
        assert_eq!(frame.len(), 3);
        assert!(
            frame
                .read(SlotId::new(0))
                .is_some_and(|cell| !cell.is_initialized())
        );
        assert!(
            frame
                .read(SlotId::new(2))
                .is_some_and(|cell| !cell.is_initialized())
        );
        Ok(())
    }

    #[test]
    fn reset_clears_initialized_slots() -> Result<(), String> {
        let mut frame = Frame::new(1).map_err(|_| "allocation")?;
        assert!(
            frame
                .write(
                    SlotId::new(0),
                    SlotCell::value(SlotValue::Null, Taint::Secret)
                )
                .is_ok()
        );
        assert!(
            frame
                .read(SlotId::new(0))
                .is_some_and(SlotCell::is_initialized)
        );
        frame.reset();
        assert!(
            frame
                .read(SlotId::new(0))
                .is_some_and(|cell| !cell.is_initialized())
        );
        Ok(())
    }

    #[test]
    fn invalid_slot_is_rejected() -> Result<(), String> {
        let mut frame = Frame::new(1).map_err(|_| "allocation")?;
        assert!(frame.write(SlotId::new(1), SlotCell::empty()).is_err());
        assert!(frame.read(SlotId::new(1)).is_none());
        Ok(())
    }

    #[test]
    fn zero_slots_is_valid_and_limit_is_enforced() -> Result<(), String> {
        assert_eq!(Frame::new(0)?.len(), 0);
        assert!(Frame::new(MAX_FRAME_SLOTS + 1).is_err());
        Ok(())
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;
    use crate::value::{SlotValue, Taint};

    #[kani::proof]
    #[kani::unwind(17)]
    fn valid_slot_write_and_read() {
        let count = 16_usize;
        let raw = kani::any::<u32>();
        let index = raw % 16;
        let slot = SlotId::new(index);
        let Ok(mut frame) = Frame::new(count) else {
            return;
        };
        assert!(
            frame
                .write(slot, SlotCell::value(SlotValue::Null, Taint::Clean))
                .is_ok()
        );
        assert!(frame.read(slot).is_some_and(SlotCell::is_initialized));
    }

    #[kani::proof]
    #[kani::unwind(17)]
    fn out_of_bounds_write_is_rejected() {
        let Ok(mut frame) = Frame::new(16) else {
            return;
        };
        let slot = SlotId::new(16);
        assert!(frame.write(slot, SlotCell::empty()).is_err());
        assert!(frame.read(slot).is_none());
    }
}
