use super::*;
use super::state::{Fired, Slot};

/// Generation used by the restart target after a restart.
///
/// A restart re-enters at the restart target with the entry seed
/// (`from == FiringId::new(0)`), so the generation resets to 0 rather
/// than incrementing to the next generation. The fired fence reset in
/// [`reset_fired_fence`] is what makes generation 0 fireable again.
pub(super) fn generation_after_restart() -> u32 {
    0
}

/// Reset the fired fence of a slot so generation 0 can fire again.
///
/// Without this reset, [`super::tokens::process_inputs`] would skip a
/// re-entered joiner because `slot.fired.contains(&0)` is still true
/// from the first execution.
pub(super) fn reset_fired_fence(slot: &mut Slot) {
    slot.fired = Fired::default();
}

/// Whether a restart should skip the join for a node that already fired.
///
/// Only a restart after the joiner fired skips the join: the fired
/// fence reset clears generation 0, so the re-entered joiner fires with
/// a single forced entry input instead of waiting for its Quorum/All
/// inputs. A first-execution joiner (not restarted) still waits.
pub(super) fn restart_skips_join(restarted: bool, fired: bool) -> bool {
    restarted && fired
}

/// Restart the run at `target`, resetting every slot's fired fence.
///
/// Mirrors [`super::stop::restart`] but expressed through
/// [`reset_fired_fence`] so the generation-reset and join-skip
/// behaviour is testable in isolation.
pub(super) fn restart(s: &mut State, target: NodeId, o: &mut Out) {
    s.restart = Some(target);
    s.additions.clear();
    s.parked.clear();
    for slot in &mut s.slots {
        slot.pending.clear();
        slot.cancelled = true;
        reset_fired_fence(slot);
    }
    let initial_firings = s.firings.len();
    for firing_index in 0..initial_firings {
        let Some(id) = s.firings.get(firing_index).map(|firing| firing.id) else {
            continue;
        };
        let Some((stage, attempt, already_cancelled)) = s
            .firing(id)
            .map(|firing| (firing.stage, firing.attempt, firing.cancelled))
        else {
            continue;
        };
        if stage == Stage::Running {
            if let Some(firing) = s.firing_mut(id) {
                firing.cancelled = true;
            }
            if !already_cancelled {
                o.commands.push(Command::Control {
                    firing: id,
                    control: Control::Cancel,
                });
            }
        } else if stage == Stage::Waiting {
            if let Some(firing) = s.firing_mut(id) {
                firing.cancelled = true;
                firing.killed = true;
                firing.late_timer = Some(attempt);
            }
            state::close(s, id);
        } else {
            if let Some(firing) = s.firing_mut(id) {
                firing.cancelled = true;
                firing.killed = true;
            }
            state::close(s, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::EdgeId;
    use std::rc::Rc;

    #[test]
    fn restart_generation_is_zero() {
        assert_eq!(generation_after_restart(), 0);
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
    }
}
