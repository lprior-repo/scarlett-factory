use crate::contracts::factory_dispatch_maintenance::ReconcileClock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwedReconcile {
    enabled: bool,
    owed: bool,
    last_bound_ms: Option<i64>,
    clock: ReconcileClock,
    interval_ms: i64,
}

impl OwedReconcile {
    pub fn new(enabled: bool, interval_ms: i64) -> Self {
        Self {
            enabled,
            owed: true,
            last_bound_ms: None,
            clock: ReconcileClock::default(),
            interval_ms,
        }
    }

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

    pub fn due_ms(&self) -> Option<i64> {
        self.owed.then(|| self.clock.due_ms(self.interval_ms))
    }

    fn bound_window_open(&self, now_ms: i64) -> bool {
        self.last_bound_ms
            .is_some_and(|last| now_ms - last < self.interval_ms)
    }
}
