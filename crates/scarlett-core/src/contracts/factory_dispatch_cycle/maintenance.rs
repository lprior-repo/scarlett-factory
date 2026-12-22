use crate::contracts::factory_dispatch_policy::POLL_MS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceLane {
    Approval,
    StageMessage,
    RouteAgain,
    GitlabAuthoring,
}

pub const MAINTENANCE_LANES: [MaintenanceLane; 4] = [
    MaintenanceLane::Approval,
    MaintenanceLane::StageMessage,
    MaintenanceLane::RouteAgain,
    MaintenanceLane::GitlabAuthoring,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaintenancePlan {
    claimed: [bool; MAINTENANCE_LANES.len()],
    due_at_ms: [i64; MAINTENANCE_LANES.len()],
    wake_pending: [bool; MAINTENANCE_LANES.len()],
}

impl Default for MaintenancePlan {
    fn default() -> Self {
        Self {
            claimed: [false; MAINTENANCE_LANES.len()],
            due_at_ms: [i64::MIN; MAINTENANCE_LANES.len()],
            wake_pending: [false; MAINTENANCE_LANES.len()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_claim_is_exclusive_and_idle_rechecks_after_poll_interval() {
        let mut plan = MaintenancePlan::default();
        assert!(plan.claim(MaintenanceLane::Approval, 0));
        assert!(!plan.claim(MaintenanceLane::Approval, 0));
        plan.finish(MaintenanceLane::Approval, 10, false);
        assert!(!plan.claim(MaintenanceLane::Approval, 10));
        assert!(plan.claim(MaintenanceLane::Approval, 10 + POLL_MS));
    }

    #[test]
    fn progress_allows_immediate_reclaim_and_time_saturates() {
        let mut plan = MaintenancePlan::default();
        assert!(plan.claim(MaintenanceLane::GitlabAuthoring, 0));
        plan.finish(MaintenanceLane::GitlabAuthoring, i64::MAX, false);
        assert!(plan.claim(MaintenanceLane::GitlabAuthoring, i64::MAX));
        plan.finish(MaintenanceLane::GitlabAuthoring, 4, true);
        assert!(plan.claim(MaintenanceLane::GitlabAuthoring, 4));
    }

    #[test]
    fn wake_during_claim_survives_idle_finish() {
        let mut plan = MaintenancePlan::default();
        assert!(plan.claim(MaintenanceLane::StageMessage, 0));
        plan.wake();
        plan.finish(MaintenanceLane::StageMessage, 50, false);
        assert!(plan.claim(MaintenanceLane::StageMessage, 50));
        assert!(!plan.claim(MaintenanceLane::StageMessage, 50));
    }

    #[test]
    fn wake_releases_route_and_stage_lanes_without_touching_others() {
        let mut plan = MaintenancePlan::default();
        assert!(plan.claim(MaintenanceLane::RouteAgain, 0));
        plan.finish(MaintenanceLane::RouteAgain, 0, false);
        plan.finish(MaintenanceLane::StageMessage, 0, false);
        plan.finish(MaintenanceLane::Approval, 0, false);
        plan.finish(MaintenanceLane::GitlabAuthoring, 0, false);
        plan.wake();
        let before_poll = POLL_MS - 1;
        assert!(plan.claim(MaintenanceLane::RouteAgain, before_poll));
        assert!(plan.claim(MaintenanceLane::StageMessage, before_poll));
        assert!(!plan.claim(MaintenanceLane::Approval, before_poll));
        assert!(!plan.claim(MaintenanceLane::GitlabAuthoring, before_poll));
        assert!(plan.claim(MaintenanceLane::Approval, POLL_MS));
        assert!(plan.claim(MaintenanceLane::GitlabAuthoring, POLL_MS));
    }
}

impl MaintenancePlan {
    fn index(lane: MaintenanceLane) -> usize {
        match lane {
            MaintenanceLane::Approval => 0,
            MaintenanceLane::StageMessage => 1,
            MaintenanceLane::RouteAgain => 2,
            MaintenanceLane::GitlabAuthoring => 3,
        }
    }

    pub fn claim(&mut self, lane: MaintenanceLane, now_ms: i64) -> bool {
        let index = Self::index(lane);
        if self.claimed[index]
            || now_ms < self.due_at_ms[index]
            || !crate::guards::eligible(0, 1, 1)
        {
            return false;
        }
        self.claimed[index] = true;
        true
    }

    pub fn finish(&mut self, lane: MaintenanceLane, now_ms: i64, progress: bool) {
        let index = Self::index(lane);
        self.claimed[index] = false;
        if self.wake_pending[index] {
            self.wake_pending[index] = false;
            self.due_at_ms[index] = now_ms;
        } else {
            self.due_at_ms[index] = if progress {
                now_ms
            } else {
                now_ms.saturating_add(POLL_MS)
            };
        }
    }

    pub fn wake(&mut self) {
        for lane in [MaintenanceLane::StageMessage, MaintenanceLane::RouteAgain] {
            let index = Self::index(lane);
            if self.claimed[index] {
                self.wake_pending[index] = true;
            } else {
                self.due_at_ms[index] = i64::MIN;
            }
        }
    }
}
