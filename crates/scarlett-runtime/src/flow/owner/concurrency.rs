use std::collections::{BTreeMap, VecDeque, btree_map::Entry};
use std::fmt;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConcurrencyStrategy {
    CancelInProgress,
    GroupRoundRobin,
    CancelNewest,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DispatchAction {
    Start {
        run_id: u64,
        concurrency_key: String,
    },
    Cancel {
        run_id: u64,
    },
    Queue {
        run_id: u64,
        concurrency_key: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConcurrencyError {
    ZeroMaxRuns,
    DuplicateRun(u64),
    UnknownRun(u64),
    NotRunning(u64),
}

impl fmt::Display for ConcurrencyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroMaxRuns => write!(formatter, "max_runs must be greater than zero"),
            Self::DuplicateRun(run_id) => write!(formatter, "run {run_id} is already tracked"),
            Self::UnknownRun(run_id) => write!(formatter, "run {run_id} is not tracked"),
            Self::NotRunning(run_id) => write!(formatter, "run {run_id} is not running"),
        }
    }
}

impl std::error::Error for ConcurrencyError {}

#[derive(Debug, Default)]
struct KeyState {
    active: VecDeque<u64>,
    queued: VecDeque<u64>,
}

#[derive(Debug)]
pub struct ConcurrencyController {
    max_runs: usize,
    strategy: ConcurrencyStrategy,
    keys: BTreeMap<String, KeyState>,
    locations: BTreeMap<u64, String>,
    round_robin_cursor: Option<String>,
}

impl ConcurrencyController {
    pub fn new(max_runs: usize, strategy: ConcurrencyStrategy) -> Result<Self, ConcurrencyError> {
        if max_runs == 0 {
            return Err(ConcurrencyError::ZeroMaxRuns);
        }
        assert!(max_runs > 0);
        Ok(Self {
            max_runs,
            strategy,
            keys: BTreeMap::new(),
            locations: BTreeMap::new(),
            round_robin_cursor: None,
        })
    }

    pub fn submit(
        &mut self,
        run_id: u64,
        concurrency_key: impl Into<String>,
    ) -> Result<Vec<DispatchAction>, ConcurrencyError> {
        assert!(self.max_runs > 0);
        let concurrency_key = concurrency_key.into();
        assert!(!concurrency_key.is_empty());
        if self.locations.contains_key(&run_id) {
            return Err(ConcurrencyError::DuplicateRun(run_id));
        }
        match self.strategy {
            ConcurrencyStrategy::CancelInProgress => {
                self.submit_cancel_in_progress(run_id, concurrency_key)
            }
            ConcurrencyStrategy::GroupRoundRobin => self
                .queue(run_id, concurrency_key)
                .map(|action| vec![action]),
            ConcurrencyStrategy::CancelNewest => self.submit_cancel_newest(run_id, concurrency_key),
        }
    }

    pub fn dispatch(&mut self) -> Option<DispatchAction> {
        assert!(self.max_runs > 0);
        if self.strategy != ConcurrencyStrategy::GroupRoundRobin {
            return None;
        }
        let key = self.next_key()?;
        assert!(!key.is_empty());
        let state = self.keys.get_mut(&key)?;
        assert!(state.queued.len() > 0);
        let run_id = state.queued.pop_front()?;
        state.active.push_back(run_id);
        assert!(state.active.len() > 0);
        self.round_robin_cursor = Some(key.clone());
        assert!(self.round_robin_cursor.is_some());
        Some(DispatchAction::Start {
            run_id,
            concurrency_key: key,
        })
    }

    pub fn complete(&mut self, run_id: u64) -> Result<(), ConcurrencyError> {
        assert!(self.max_runs > 0);
        let key = self
            .locations
            .get(&run_id)
            .cloned()
            .ok_or(ConcurrencyError::UnknownRun(run_id))?;
        assert!(!key.is_empty());
        let state = self
            .keys
            .get_mut(&key)
            .ok_or(ConcurrencyError::UnknownRun(run_id))?;
        let Some(index) = state.active.iter().position(|active| *active == run_id) else {
            return Err(ConcurrencyError::NotRunning(run_id));
        };
        assert!(index < state.active.len());
        if state.active.remove(index) != Some(run_id) {
            return Err(ConcurrencyError::NotRunning(run_id));
        }
        if self.locations.remove(&run_id).is_none() {
            return Err(ConcurrencyError::UnknownRun(run_id));
        }
        Ok(())
    }

    pub fn running(&self, concurrency_key: &str) -> usize {
        self.keys
            .get(concurrency_key)
            .map_or(0, |state| state.active.len())
    }

    pub fn queued(&self, concurrency_key: &str) -> usize {
        self.keys
            .get(concurrency_key)
            .map_or(0, |state| state.queued.len())
    }

    pub fn max_runs(&self) -> usize {
        assert!(self.max_runs > 0);
        self.max_runs
    }

    pub fn strategy(&self) -> ConcurrencyStrategy {
        assert!(self.max_runs > 0);
        self.strategy
    }

    fn submit_cancel_in_progress(
        &mut self,
        run_id: u64,
        concurrency_key: String,
    ) -> Result<Vec<DispatchAction>, ConcurrencyError> {
        assert!(self.max_runs > 0);
        assert!(!concurrency_key.is_empty());
        let mut actions = Vec::new();
        if self.running(&concurrency_key) >= self.max_runs {
            assert!(self.running(&concurrency_key) > 0);
            let cancelled = if let Some(state) = self.keys.get_mut(&concurrency_key) {
                state.active.drain(..).collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            for cancelled_run in cancelled {
                if self.locations.remove(&cancelled_run).is_none() {
                    return Err(ConcurrencyError::UnknownRun(cancelled_run));
                }
                actions.push(DispatchAction::Cancel {
                    run_id: cancelled_run,
                });
            }
        }
        actions.push(self.start(run_id, concurrency_key)?);
        Ok(actions)
    }

    fn submit_cancel_newest(
        &mut self,
        run_id: u64,
        concurrency_key: String,
    ) -> Result<Vec<DispatchAction>, ConcurrencyError> {
        assert!(self.max_runs > 0);
        assert!(!concurrency_key.is_empty());
        if self.running(&concurrency_key) >= self.max_runs {
            assert!(self.running(&concurrency_key) > 0);
            return Ok(vec![DispatchAction::Cancel { run_id }]);
        }
        assert!(self.running(&concurrency_key) < self.max_runs);
        Ok(vec![self.start(run_id, concurrency_key)?])
    }

    fn start(
        &mut self,
        run_id: u64,
        concurrency_key: String,
    ) -> Result<DispatchAction, ConcurrencyError> {
        assert!(self.max_runs > 0);
        assert!(!concurrency_key.is_empty());
        self.track(run_id, &concurrency_key)?;
        self.keys
            .entry(concurrency_key.clone())
            .or_default()
            .active
            .push_back(run_id);
        self.round_robin_cursor = Some(concurrency_key.clone());
        assert!(self.round_robin_cursor.is_some());
        Ok(DispatchAction::Start {
            run_id,
            concurrency_key,
        })
    }

    fn queue(
        &mut self,
        run_id: u64,
        concurrency_key: String,
    ) -> Result<DispatchAction, ConcurrencyError> {
        assert!(self.max_runs > 0);
        assert!(!concurrency_key.is_empty());
        self.track(run_id, &concurrency_key)?;
        self.keys
            .entry(concurrency_key.clone())
            .or_default()
            .queued
            .push_back(run_id);
        Ok(DispatchAction::Queue {
            run_id,
            concurrency_key,
        })
    }

    fn track(&mut self, run_id: u64, concurrency_key: &str) -> Result<(), ConcurrencyError> {
        match self.locations.entry(run_id) {
            Entry::Occupied(_) => Err(ConcurrencyError::DuplicateRun(run_id)),
            Entry::Vacant(entry) => {
                entry.insert(concurrency_key.to_owned());
                Ok(())
            }
        }
    }

    fn next_key(&self) -> Option<String> {
        assert!(self.max_runs > 0);
        let after_cursor = self.round_robin_cursor.as_ref().and_then(|cursor| {
            self.keys
                .iter()
                .find(|(key, state)| {
                    key.as_str() > cursor.as_str()
                        && state.active.len() < self.max_runs
                        && !state.queued.is_empty()
                })
                .map(|(key, _)| key.clone())
        });
        after_cursor.or_else(|| {
            self.keys
                .iter()
                .find(|(_, state)| state.active.len() < self.max_runs && !state.queued.is_empty())
                .map(|(key, _)| key.clone())
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RateLimitError {
    ZeroBurst,
    ZeroRefill,
    ZeroWindow,
}

impl fmt::Display for RateLimitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroBurst => write!(formatter, "burst must be greater than zero"),
            Self::ZeroRefill => write!(formatter, "refill must be greater than zero"),
            Self::ZeroWindow => write!(formatter, "refill window must be greater than zero"),
        }
    }
}

impl std::error::Error for RateLimitError {}

#[derive(Debug)]
struct Bucket {
    tokens: u32,
    remainder: u128,
    last_refill: Instant,
}

#[derive(Debug)]
pub struct RateLimiter {
    burst: u32,
    refill: u32,
    window: Duration,
    buckets: BTreeMap<String, Bucket>,
}

impl RateLimiter {
    pub fn new(burst: u32, refill: u32, refill_window: Duration) -> Result<Self, RateLimitError> {
        if burst == 0 {
            return Err(RateLimitError::ZeroBurst);
        }
        assert!(burst > 0);
        if refill == 0 {
            return Err(RateLimitError::ZeroRefill);
        }
        assert!(refill > 0);
        if refill_window.is_zero() {
            return Err(RateLimitError::ZeroWindow);
        }
        assert!(!refill_window.is_zero());
        Ok(Self {
            burst,
            refill,
            window: refill_window,
            buckets: BTreeMap::new(),
        })
    }

    pub fn allow_bounded(&mut self, key: String, now: Instant, capacity: usize) -> bool {
        if !self.buckets.contains_key(&key) && self.buckets.len() >= capacity {
            let (burst, refill, window) = (self.burst, self.refill, self.window);
            self.buckets.retain(|_, bucket| {
                Self::refill_bucket(burst, refill, window, bucket, now);
                bucket.tokens < burst
            });
            if self.buckets.len() >= capacity {
                return false;
            }
        }
        self.allow(key, now)
    }

    pub fn allow(&mut self, concurrency_key: impl Into<String>, now: Instant) -> bool {
        assert!(self.burst > 0);
        assert!(self.refill > 0);
        let concurrency_key = concurrency_key.into();
        let bucket = self
            .buckets
            .entry(concurrency_key)
            .or_insert_with(|| Bucket {
                tokens: self.burst,
                remainder: 0,
                last_refill: now,
            });
        assert!(bucket.tokens <= self.burst);
        Self::refill_bucket(self.burst, self.refill, self.window, bucket, now);
        assert!(bucket.tokens <= self.burst);
        if bucket.tokens == 0 {
            return false;
        }
        assert!(bucket.tokens > 0);
        bucket.tokens -= 1;
        assert!(bucket.tokens < self.burst);
        true
    }

    pub fn remaining(&mut self, concurrency_key: &str, now: Instant) -> u32 {
        assert!(self.burst > 0);
        assert!(self.refill > 0);
        let Some(bucket) = self.buckets.get_mut(concurrency_key) else {
            return self.burst;
        };
        assert!(bucket.tokens <= self.burst);
        Self::refill_bucket(self.burst, self.refill, self.window, bucket, now);
        assert!(bucket.tokens <= self.burst);
        bucket.tokens
    }

    fn refill_bucket(burst: u32, refill: u32, period: Duration, bucket: &mut Bucket, now: Instant) {
        assert!(burst > 0);
        assert!(refill > 0);
        assert!(period.as_nanos() > 0);
        if now <= bucket.last_refill {
            return;
        }
        assert!(now > bucket.last_refill);
        let elapsed = now.duration_since(bucket.last_refill).as_nanos();
        assert!(elapsed > 0);
        let window = period.as_nanos();
        assert!(window > 0);
        let total = match elapsed
            .checked_mul(u128::from(refill))
            .and_then(|value| value.checked_add(bucket.remainder))
        {
            Some(total) => total,
            None => return,
        };
        let gained = total / window;
        bucket.remainder = total % window;
        assert!(bucket.remainder < window);
        bucket.last_refill = now;
        let missing = match u128::from(burst).checked_sub(u128::from(bucket.tokens)) {
            Some(missing) => missing,
            None => u128::from(burst),
        };
        assert!(missing <= u128::from(burst));
        if gained >= missing {
            bucket.tokens = burst;
            bucket.remainder = 0;
            return;
        }
        assert!(gained < missing);
        match u32::try_from(gained) {
            Ok(gained) => {
                let Some(next) = bucket.tokens.checked_add(gained) else {
                    bucket.tokens = burst;
                    return;
                };
                assert!(next <= burst);
                bucket.tokens = next;
            }
            Err(_) => bucket.tokens = burst,
        }
        assert!(bucket.tokens <= burst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller(max_runs: usize, strategy: ConcurrencyStrategy) -> ConcurrencyController {
        ConcurrencyController::new(max_runs, strategy).unwrap()
    }

    fn started(run_id: u64, key: &str) -> DispatchAction {
        DispatchAction::Start {
            run_id,
            concurrency_key: key.to_owned(),
        }
    }

    fn queued(run_id: u64, key: &str) -> DispatchAction {
        DispatchAction::Queue {
            run_id,
            concurrency_key: key.to_owned(),
        }
    }

    fn cancelled(run_id: u64) -> DispatchAction {
        DispatchAction::Cancel { run_id }
    }

    #[test]
    fn cancel_in_progress_cancels_active_runs_before_starting_new_run() {
        let mut controller = controller(2, ConcurrencyStrategy::CancelInProgress);
        assert_eq!(controller.submit(1, "a").unwrap(), vec![started(1, "a")]);
        assert_eq!(controller.submit(2, "a").unwrap(), vec![started(2, "a")]);
        assert_eq!(
            controller.submit(3, "a").unwrap(),
            vec![cancelled(1), cancelled(2), started(3, "a")]
        );
        assert_eq!(controller.running("a"), 1);
        assert_eq!(controller.complete(1), Err(ConcurrencyError::UnknownRun(1)));
        assert_eq!(controller.complete(3), Ok(()));
    }

    #[test]
    fn cancel_newest_rejects_overflow_without_cancelling_existing_run() {
        let mut controller = controller(1, ConcurrencyStrategy::CancelNewest);
        assert_eq!(controller.submit(1, "a").unwrap(), vec![started(1, "a")]);
        assert_eq!(controller.submit(2, "a").unwrap(), vec![cancelled(2)]);
        assert_eq!(controller.running("a"), 1);
        assert_eq!(controller.complete(1), Ok(()));
        assert_eq!(controller.submit(2, "a").unwrap(), vec![started(2, "a")]);
    }

    #[test]
    fn group_round_robin_dispatches_keys_in_rotating_order() {
        let mut controller = controller(1, ConcurrencyStrategy::GroupRoundRobin);
        for (run_id, key) in [(1, "a"), (2, "a"), (3, "b"), (4, "b")] {
            assert_eq!(
                controller.submit(run_id, key).unwrap(),
                vec![queued(run_id, key)]
            );
        }
        assert_eq!(controller.dispatch(), Some(started(1, "a")));
        assert_eq!(controller.dispatch(), Some(started(3, "b")));
        assert_eq!(controller.dispatch(), None);
        controller.complete(1).unwrap();
        controller.complete(3).unwrap();
        assert_eq!(controller.dispatch(), Some(started(2, "a")));
        assert_eq!(controller.dispatch(), Some(started(4, "b")));
        assert_eq!(controller.dispatch(), None);
    }

    #[test]
    fn group_round_robin_preserves_fifo_within_each_key() {
        let mut controller = controller(2, ConcurrencyStrategy::GroupRoundRobin);
        for run_id in 1..=3 {
            controller.submit(run_id, "a").unwrap();
        }
        controller.submit(4, "b").unwrap();
        assert_eq!(controller.dispatch(), Some(started(1, "a")));
        assert_eq!(controller.dispatch(), Some(started(4, "b")));
        assert_eq!(controller.dispatch(), Some(started(2, "a")));
        assert_eq!(controller.dispatch(), None);
        controller.complete(1).unwrap();
        assert_eq!(controller.dispatch(), Some(started(3, "a")));
        assert_eq!(controller.running("a"), 2);
        assert_eq!(controller.running("b"), 1);
    }

    #[test]
    fn group_round_robin_enforces_max_runs_per_key() {
        let mut controller = controller(1, ConcurrencyStrategy::GroupRoundRobin);
        controller.submit(1, "a").unwrap();
        controller.submit(2, "a").unwrap();
        assert_eq!(controller.dispatch(), Some(started(1, "a")));
        assert_eq!(controller.dispatch(), None);
        assert_eq!(controller.running("a"), 1);
        assert_eq!(controller.queued("a"), 1);
        controller.complete(1).unwrap();
        assert_eq!(controller.dispatch(), Some(started(2, "a")));
    }

    #[test]
    fn controller_rejects_zero_limits_duplicate_runs_and_invalid_completion() {
        assert_eq!(
            ConcurrencyController::new(0, ConcurrencyStrategy::CancelNewest).unwrap_err(),
            ConcurrencyError::ZeroMaxRuns
        );
        let mut controller = controller(2, ConcurrencyStrategy::GroupRoundRobin);
        controller.submit(1, "a").unwrap();
        assert_eq!(
            controller.submit(1, "b"),
            Err(ConcurrencyError::DuplicateRun(1))
        );
        assert_eq!(controller.complete(1), Err(ConcurrencyError::NotRunning(1)));
        assert_eq!(
            controller.complete(99),
            Err(ConcurrencyError::UnknownRun(99))
        );
    }

    #[test]
    fn bounded_rate_limiter_keeps_active_limits_and_reclaims_full_buckets() {
        let now = Instant::now();
        let mut limiter = RateLimiter::new(1, 1, Duration::from_secs(1)).unwrap();
        assert!(limiter.allow_bounded("a".into(), now, 1));
        assert!(!limiter.allow_bounded("b".into(), now, 1));
        assert!(!limiter.allow_bounded("a".into(), now, 1));
        assert!(limiter.allow_bounded("b".into(), now + Duration::from_secs(1), 1));
    }

    #[test]
    fn rate_limiter_enforces_burst_and_isolates_keys() {
        let now = Instant::now();
        let mut limiter = RateLimiter::new(2, 1, Duration::from_secs(1)).unwrap();
        assert!(limiter.allow("a", now));
        assert!(limiter.allow("a", now));
        assert!(!limiter.allow("a", now));
        assert!(limiter.allow("b", now));
        assert_eq!(limiter.remaining("a", now), 0);
        assert_eq!(limiter.remaining("b", now), 1);
    }

    #[test]
    fn rate_limiter_refills_gradually_over_the_window() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(1, 1, Duration::from_secs(1)).unwrap();
        assert!(limiter.allow("a", start));
        assert!(!limiter.allow("a", start + Duration::from_millis(500)));
        assert!(limiter.allow("a", start + Duration::from_secs(1)));
        assert!(!limiter.allow("a", start + Duration::from_secs(1)));
    }

    #[test]
    fn rate_limiter_caps_refill_at_burst_and_preserves_fractional_tokens() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(3, 3, Duration::from_secs(1)).unwrap();
        for _ in 0..3 {
            assert!(limiter.allow("a", start));
        }
        assert_eq!(
            limiter.remaining("a", start + Duration::from_millis(500)),
            1
        );
        assert_eq!(limiter.remaining("a", start + Duration::from_secs(2)), 3);
        for _ in 0..3 {
            assert!(limiter.allow("a", start + Duration::from_secs(2)));
        }
        assert!(!limiter.allow("a", start + Duration::from_secs(2)));
    }

    #[test]
    fn rejected_rate_limit_requests_do_not_consume_tokens() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(1, 1, Duration::from_secs(1)).unwrap();
        assert!(limiter.allow("a", start));
        assert!(!limiter.allow("a", start));
        assert!(limiter.allow("a", start + Duration::from_secs(1)));
    }

    #[test]
    fn rate_limiter_rejects_invalid_configuration() {
        assert_eq!(
            RateLimiter::new(0, 1, Duration::from_secs(1)).unwrap_err(),
            RateLimitError::ZeroBurst
        );
        assert_eq!(
            RateLimiter::new(1, 0, Duration::from_secs(1)).unwrap_err(),
            RateLimitError::ZeroRefill
        );
        assert_eq!(
            RateLimiter::new(1, 1, Duration::ZERO).unwrap_err(),
            RateLimitError::ZeroWindow
        );
    }
}
