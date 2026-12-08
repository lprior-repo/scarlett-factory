//! Port of the owed tool-result reconcile state in `FactoryDecisionDispatcher`: `noteBoundThreadRun`,
//! the owed transitions at the top of `#cycle`, and `#maybeReconcileToolResults`.
//!
//! A bound-thread step arms the owed reconcile and keeps the loop active for one interval. While
//! owed, a reconcile starts at most once per interval and only when nothing is active; it clears
//! once a start happens with the loop idle. The loop's delay takes the owed due time from here.

use crate::factory_dispatch_maintenance::ReconcileClock;

/// Owed-reconcile state for one dispatcher. `enabled` is false when no tool-result reconcile is wired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwedReconcile {
    enabled: bool,
    owed: bool,
    last_bound_ms: Option<i64>,
    clock: ReconcileClock,
    interval_ms: i64,
}

impl OwedReconcile {
    /// Starts owed, as the dispatcher does, so the first cycle runs the reconcile.
    pub fn new(enabled: bool, interval_ms: i64) -> Self {
        Self {
            enabled,
            owed: true,
            last_bound_ms: None,
            clock: ReconcileClock::default(),
            interval_ms,
        }
    }

    /// `noteBoundThreadRun`: returns `true` when the caller must wake the loop.
    pub fn note_bound_thread_run(&mut self, now_ms: i64) -> bool {
        if !self.enabled {
            return false;
        }
        self.last_bound_ms = Some(now_ms);
        if self.owed {
            return false;
        }
        self.owed = true;
        true
    }

    /// The owed transitions at the top of one `#cycle`. `busy` reports runs or threads in flight
    /// outside the bound-thread window. Returns `true` when a tool-result reconcile starts.
    pub fn begin_cycle(&mut self, now_ms: i64, busy: bool, reconcile_in_flight: bool) -> bool {
        let active = busy || self.bound_window_open(now_ms);
        if !self.enabled {
            self.owed = false;
        } else if active {
            self.owed = true;
        }
        let started = self.owed
            && self
                .clock
                .try_start(now_ms, reconcile_in_flight, self.interval_ms);
        if started && !active {
            self.owed = false;
        }
        started
    }

    /// The owed due time the loop's next delay must respect, or `None` when nothing is owed.
    pub fn due_ms(&self) -> Option<i64> {
        self.owed.then(|| self.clock.due_ms(self.interval_ms))
    }

    fn bound_window_open(&self, now_ms: i64) -> bool {
        self.last_bound_ms
            .is_some_and(|last| now_ms - last < self.interval_ms)
    }
}
