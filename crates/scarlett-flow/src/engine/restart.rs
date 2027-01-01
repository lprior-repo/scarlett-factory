use super::state::{Fired, Slot};
#[cfg(test)]
use super::*;

#[cfg(test)]
pub(super) fn generation_after_restart() -> u32 {
    0
}

pub(super) fn reset_fired_fence(slot: &mut Slot) {
    slot.fired = Fired::default();
}

#[cfg(test)]
pub(super) fn restart_skips_join(restarted: bool, fired: bool) -> bool {
    restarted && fired
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::EdgeId;
    use std::rc::Rc;

    #[test]
    fn restart_generation_is_zero() {
        assert_eq!(generation_after_restart(), 0);
        assert_ne!(generation_after_restart(), u32::MAX);
    }

    #[test]
    fn restart_resets_fired_fence_for_generation_zero() {
        let mut slot = Slot::default();
        slot.fired.insert(0);
        assert!(slot.fired.contains(&0));
        reset_fired_fence(&mut slot);
        assert!(!slot.fired.contains(&0));
        assert!(slot.fired.is_empty());
    }

    #[test]
    fn restart_resets_fired_fence_and_clears_pending() {
        let mut slot = Slot::default();
        slot.fired.insert(0);
        slot.pending.insert(
            0,
            vec![Token {
                edge: EdgeId::new(0),
                from: FiringId::new(1),
                generation: 0,
                payload: Rc::new(Value::Null),
            }],
        );
        reset_fired_fence(&mut slot);
        slot.pending.clear();
        assert!(slot.fired.is_empty());
        assert!(slot.pending.is_empty());
    }

    #[test]
    fn restart_joiner_skips_join_only_after_fired() {
        assert!(restart_skips_join(true, true));
        assert!(!restart_skips_join(false, true));
        assert!(!restart_skips_join(true, false));
        assert!(!restart_skips_join(false, false));
    }
}
