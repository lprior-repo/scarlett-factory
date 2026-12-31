//! Hatchet fan-out / fan-in, retry and scheduling patterns, ported from
//! Restate's worker partition into scarlett-flow pure-core style.
//!
//! Pure-core contract (mirrors `engine::apply` / `start` / `replay` / `owed`
//! and `replay::catch_up`):
//!
//! * State is immutable input; `apply(state, event, out) -> (state, out)`
//!   is the only transition. No I/O, no wall clock, no global state.
//! * `start(config)` builds the initial state; `catch_up(state, events)`
//!   folds a log of events through `apply`; `replay(events)` is
//!   `catch_up(start(config), events)`.
//! * `owed(state)` is the pure query: which commands the outside world
//!   should perform next (launch children, join, fire).
//! * Determinism: every jitter draw is seeded (SplitMix64 over
//!   `seed ^ attempt`), every schedule is evaluated against a virtual
//!   `now_ms` supplied by the event. Same log => same records.
//!
//! Three state machines:
//!
//! * [`Fanout`] — one input expands into N children (fan-out). Children
//!   launch up to `max_parallel`; `fail_fast` stops the band on the first
//!   failure; completion is `All` / `Quorum(n)` / `Any`.
//! * [`Fanin`] — N arrivals join into one result. `All` / `Quorum(n)` /
//!   `Any`, with per-slot retry via [`RetryPolicy`].
//! * [`Scheduler`] — periodic / delayed / absolute scheduling on a
//!   virtual clock, with `Burst` or `Coalesce` handling of missed ticks.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FanoutId(pub u32);

impl FanoutId {
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChildId(pub u32);

impl ChildId {
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Success,
    PartialSuccess,
    Failure,
    TimedOut,
    Skipped,
    Cancelled,
}

impl Status {
    pub const fn success(self) -> bool {
        matches!(self, Self::Success | Self::PartialSuccess)
    }
    pub const fn failed(self) -> bool {
        matches!(self, Self::Failure | Self::TimedOut)
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::PartialSuccess => "partial_success",
            Self::Failure => "failure",
            Self::TimedOut => "timed_out",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: Status,
    pub output: Value,
    pub class: Option<String>,
}

impl Outcome {
    pub fn new(status: Status, output: Value) -> Self {
        Self {
            status,
            output,
            class: None,
        }
    }
    pub fn success(output: Value) -> Self {
        Self::new(Status::Success, output)
    }
    pub fn failure(output: Value) -> Self {
        Self::new(Status::Failure, output)
    }
    pub fn failed(&self) -> bool {
        self.status.failed()
    }
}

/// How many children must settle before the band joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinPolicy {
    /// Every child.
    All,
    /// At least `n` children (success or failure).
    Quorum(usize),
    /// The first child.
    Any,
}

impl JoinPolicy {
    pub fn satisfied(self, done: usize, total: usize) -> bool {
        match self {
            Self::All => done == total,
            Self::Quorum(n) => done >= n,
            Self::Any => done >= 1,
        }
    }
}

/// Deterministic retry policy: exponential backoff with seeded jitter.
///
/// `attempt` is the retry number (1 = first retry after the first
/// failure). The first try is attempt 0 and never retries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub initial_ms: u64,
    pub factor: u64,
    pub max_ms: u64,
    pub jitter: Jitter,
    pub retry_on: Vec<Status>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Jitter {
    None,
    /// Uniform in `[0, base]`.
    Full,
    /// Uniform in `[base / 2, base]`.
    Equal,
}

impl RetryPolicy {
    pub fn new(max_attempts: u32, initial_ms: u64, factor: u64, max_ms: u64) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            initial_ms,
            factor,
            max_ms,
            jitter: Jitter::Full,
            retry_on: vec![Status::Failure, Status::TimedOut],
        }
    }

    pub fn never() -> Self {
        Self {
            max_attempts: 1,
            initial_ms: 0,
            factor: 1,
            max_ms: 0,
            jitter: Jitter::None,
            retry_on: vec![],
        }
    }

    /// Does `attempt` (retry number, 1-based) still have budget?
    pub fn allows(&self, attempt: u32) -> bool {
        attempt >= 1 && attempt <= self.max_attempts
    }

    pub fn retryable(&self, status: Status) -> bool {
        self.retry_on.contains(&status)
    }

    /// Base delay for retry `attempt` (1-based), before jitter.
    pub fn base_delay(&self, attempt: u32) -> u64 {
        if attempt == 0 {
            return 0;
        }
        bounded_delay(
            self.initial_ms,
            self.factor,
            u64::from(attempt - 1),
            self.max_ms,
        )
    }

    /// Deterministic delay for retry `attempt`, seeded by `seed`.
    /// `None` when the attempt is out of budget or the status is not
    /// retryable.
    pub fn delay_for_attempt(&self, attempt: u32, seed: u64, status: Status) -> Option<u64> {
        if !self.allows(attempt) || !self.retryable(status) {
            return None;
        }
        let base = self.base_delay(attempt);
        Some(match self.jitter {
            Jitter::None => base,
            Jitter::Full => {
                let half = base / 2;
                half + (splitmix64(seed ^ u64::from(attempt).wrapping_mul(0x9E37_79B9_7F4A_7C15)) % (half + 1))
            }
            Jitter::Equal => {
                let half = base / 2;
                half + (splitmix64(seed ^ u64::from(attempt).wrapping_mul(0x9E37_79B9_7F4A_7C15)) % (half + 1))
            }
        })
    }

    /// Delay for the next retry of a failed outcome.
    pub fn next_delay(&self, attempt: u32, seed: u64, outcome: &Outcome) -> Option<u64> {
        self.delay_for_attempt(attempt, seed, outcome.status)
    }
}

fn bounded_delay(initial: u64, factor: u64, exponent: u64, cap: u64) -> u64 {
    if factor == 0 && exponent != 0 {
        return 0;
    }
    let mut result = initial.min(cap);
    if result == 0 || exponent == 0 {
        return result;
    }
    let mut base = factor.min(cap);
    let mut power = exponent;
    while power != 0 && result < cap {
        if power & 1 != 0 {
            result = bounded_mul(result, base, cap);
        }
        power >>= 1;
        if power != 0 {
            base = bounded_mul(base, base, cap);
        }
    }
    result
}

fn bounded_mul(left: u64, right: u64, cap: u64) -> u64 {
    if left == 0 || right == 0 {
        return 0;
    }
    if left > cap / right {
        cap
    } else {
        left * right
    }
}

/// SplitMix64: deterministic PRNG for jitter. Same seed + attempt =>
/// same draw, so replay is byte-for-byte reproducible.
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_4486_4098_27F9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_41C6_2B27_8015);
    x ^ (x >> 31)
}

// ---------------------------------------------------------------------------
// Fanout: one input expands into N children.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FanoutConfig {
    pub id: FanoutId,
    pub max_parallel: usize,
    pub fail_fast: bool,
    pub join: JoinPolicy,
    pub retry: RetryPolicy,
}

impl FanoutConfig {
    pub fn new(id: FanoutId) -> Self {
        Self {
            id,
            max_parallel: usize::MAX,
            fail_fast: false,
            join: JoinPolicy::All,
            retry: RetryPolicy::new(3, 100, 2, 1_000),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FanoutEvent {
    Start { items: Vec<Value> },
    ChildStarted { child: ChildId },
    ChildFinished { child: ChildId, outcome: Outcome },
    ChildRetried { child: ChildId },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FanoutRecord {
    Host(FanoutEvent),
    Launched { child: ChildId, item: Value },
    Joined { results: Vec<Outcome> },
    FailedFast { child: ChildId },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FanoutCommand {
    Launch { child: ChildId, item: Value },
    Join { results: Vec<Outcome> },
    FailFast { child: ChildId },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FanoutOut {
    pub records: Vec<FanoutRecord>,
    pub commands: Vec<FanoutCommand>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChildState {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Child {
    pub id: ChildId,
    pub item: Value,
    pub state: ChildState,
    pub outcome: Option<Outcome>,
    pub attempt: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fanout {
    pub config: FanoutConfig,
    pub children: Vec<Child>,
    pub generation: u32,
    pub failed_fast: bool,
    pub joined: bool,
}

impl Fanout {
    pub fn start(config: FanoutConfig) -> Self {
        Self {
            config,
            children: Vec::new(),
            generation: 0,
            failed_fast: false,
            joined: false,
        }
    }

    /// Apply one event, producing records and owed commands.
    pub fn apply(mut state: Self, event: FanoutEvent, mut out: FanoutOut) -> (Self, FanoutOut) {
        match &event {
            FanoutEvent::Start { items } => {
                if state.children.is_empty() {
                    state.generation += 1;
                    state.children = items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| Child {
                            id: ChildId::new(index as u32),
                            item: item.clone(),
                            state: ChildState::Pending,
                            outcome: None,
                            attempt: 1,
                        })
                        .collect();
                }
            }
            FanoutEvent::ChildStarted { child } => {
                if let Some(c) = state.children.get_mut(child.get() as usize) {
                    if c.state == ChildState::Pending {
                        c.state = ChildState::Running;
                        out.commands.push(FanoutCommand::Launch {
                            child: *child,
                            item: c.item.clone(),
                        });
                        out.records.push(FanoutRecord::Launched {
                            child: *child,
                            item: c.item.clone(),
                        });
                    }
                }
            }
            FanoutEvent::ChildFinished { child, outcome } => {
                if let Some(c) = state.children.get_mut(child.get() as usize) {
                    if c.state == ChildState::Running {
                        c.outcome = Some(outcome.clone());
                        c.state = if outcome.status.success() {
                            ChildState::Done
                        } else {
                            ChildState::Failed
                        };
                        if c.state == ChildState::Failed && state.config.fail_fast {
                            state.failed_fast = true;
                            out.records.push(FanoutRecord::FailedFast { child: *child });
                            out.commands.push(FanoutCommand::FailFast { child: *child });
                        }
                    }
                }
            }
            FanoutEvent::ChildRetried { child } => {
                if let Some(c) = state.children.get_mut(child.get() as usize) {
                    if c.state == ChildState::Failed && state.config.retry.allows(c.attempt + 1) {
                        c.attempt += 1;
                        c.state = ChildState::Pending;
                    }
                }
            }
        }
        out.records.insert(0, FanoutRecord::Host(event));
        (state, out)
    }

    /// Fold a log of events through `apply`, validating each event
    /// against the state it lands in. Deterministic: same log => same
    /// records.
    pub fn catch_up(mut state: Self, events: &[FanoutEvent]) -> Result<Self, FanoutError> {
        let mut out = FanoutOut::default();
        for event in events {
            let (next, next_out) = Self::apply(state, event.clone(), out);
            state = next;
            out = next_out;
            if !state.valid() {
                return Err(FanoutError::InvalidEvent(event.clone()));
            }
        }
        Ok(state)
    }

    pub fn replay(config: FanoutConfig, events: &[FanoutEvent]) -> Result<Self, FanoutError> {
        Self::catch_up(Self::start(config), events)
    }

    /// Commands the outside world should perform next: launch pending
    /// children up to `max_parallel`, or join when the join policy is
    /// satisfied.
    pub fn owed(state: &Self) -> Vec<FanoutCommand> {
        if state.joined {
            return Vec::new();
        }
        if state.failed_fast {
            return state
                .children
                .iter()
                .filter(|c| c.state == ChildState::Failed)
                .map(|c| FanoutCommand::FailFast { child: c.id })
                .collect();
        }
        let mut active = state.children.iter().filter(|c| c.state == ChildState::Running).count();
        let mut commands = Vec::new();
        for child in &state.children {
            if child.state == ChildState::Pending && active < state.config.max_parallel {
                active += 1;
                commands.push(FanoutCommand::Launch {
                    child: child.id,
                    item: child.item.clone(),
                });
            }
        }
        if state.join_satisfied() && !state.joined {
            commands.push(FanoutCommand::Join {
                results: state.children.iter().filter_map(|c| c.outcome.clone()).collect(),
            });
        }
        commands
    }

    pub fn join_satisfied(&self) -> bool {
        let done = self.children.iter().filter(|c| matches!(c.state, ChildState::Done | ChildState::Failed)).count();
        self.config.join.satisfied(done, self.children.len())
    }

    fn valid(&self) -> bool {
        self.children.iter().enumerate().all(|(index, c)| c.id.get() == index as u32)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FanoutError {
    #[error("invalid fanout event: {0:?}")]
    InvalidEvent(FanoutEvent),
}

// ---------------------------------------------------------------------------
// Fanin: N arrivals join into one result.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaninConfig {
    pub id: FanoutId,
    pub expected: usize,
    pub join: JoinPolicy,
    pub retry: RetryPolicy,
}

impl FaninConfig {
    pub fn new(id: FanoutId, expected: usize) -> Self {
        Self {
            id,
            expected,
            join: JoinPolicy::All,
            retry: RetryPolicy::new(3, 100, 2, 1_000),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FaninEvent {
    Arrive { slot: ChildId, outcome: Outcome },
    Retry { slot: ChildId },
    Reset,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FaninRecord {
    Host(FaninEvent),
    Joined { results: Vec<Outcome> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FaninCommand {
    Join { results: Vec<Outcome> },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FaninOut {
    pub records: Vec<FaninRecord>,
    pub commands: Vec<FaninCommand>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotState {
    Pending,
    Done,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Slot {
    pub id: ChildId,
    pub state: SlotState,
    pub outcome: Option<Outcome>,
    pub attempt: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fanin {
    pub config: FaninConfig,
    pub slots: Vec<Slot>,
    pub joined: bool,
}

impl Fanin {
    pub fn start(config: FaninConfig) -> Self {
        Self {
            slots: (0..config.expected)
                .map(|index| Slot {
                    id: ChildId::new(index as u32),
                    state: SlotState::Pending,
                    outcome: None,
                    attempt: 1,
                })
                .collect(),
            config,
            joined: false,
        }
    }

    pub fn apply(mut state: Self, event: FaninEvent, mut out: FaninOut) -> (Self, FaninOut) {
        match &event {
            FaninEvent::Arrive { slot, outcome } => {
                if let Some(s) = state.slots.get_mut(slot.get() as usize) {
                    if s.state == SlotState::Pending {
                        s.outcome = Some(outcome.clone());
                        s.state = if outcome.status.success() {
                            SlotState::Done
                        } else {
                            SlotState::Failed
                        };
                    }
                }
            }
            FaninEvent::Retry { slot } => {
                if let Some(s) = state.slots.get_mut(slot.get() as usize) {
                    if s.state == SlotState::Failed && state.config.retry.allows(s.attempt + 1) {
                        s.attempt += 1;
                        s.state = SlotState::Pending;
                    }
                }
            }
            FaninEvent::Reset => {
                state = Self::start(state.config.clone());
            }
        }
        out.records.insert(0, FaninRecord::Host(event));
        (state, out)
    }

    pub fn catch_up(mut state: Self, events: &[FaninEvent]) -> Result<Self, FanoutError> {
        let mut out = FaninOut::default();
        for event in events {
            let (next, next_out) = Self::apply(state, event.clone(), out);
            state = next;
            out = next_out;
        }
        Ok(state)
    }

    pub fn replay(config: FaninConfig, events: &[FaninEvent]) -> Result<Self, FanoutError> {
        Self::catch_up(Self::start(config), events)
    }

    /// Join command once the join policy is satisfied.
    pub fn owed(state: &Self) -> Vec<FaninCommand> {
        if state.joined {
            return Vec::new();
        }
        let done = state.slots.iter().filter(|s| matches!(s.state, SlotState::Done | SlotState::Failed)).count();
        if state.config.join.satisfied(done, state.slots.len()) {
            vec![FaninCommand::Join {
                results: state.slots.iter().filter_map(|s| s.outcome.clone()).collect(),
            }]
        } else {
            Vec::new()
        }
    }
}

// ---------------------------------------------------------------------------
// Scheduler: periodic / delayed / absolute scheduling on a virtual clock.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Schedule {
    At(u64),
    Every { period_ms: u64, offset_ms: u64 },
    Delayed { delay_ms: u64 },
}

impl Schedule {
    /// First fire at or after `now_ms` (used for the initial state).
    pub fn next_after(&self, now_ms: u64) -> u64 {
        match *self {
            Schedule::At(at) => at,
            Schedule::Every { period_ms, offset_ms } => {
                if period_ms == 0 {
                    return offset_ms;
                }
                let mut next = offset_ms;
                while next < now_ms {
                    next += period_ms;
                }
                next
            }
            Schedule::Delayed { delay_ms } => now_ms + delay_ms,
        }
    }

    /// First fire strictly after `now_ms` (used when advancing past a fire).
    pub fn next_after_exclusive(&self, now_ms: u64) -> u64 {
        match *self {
            Schedule::At(at) => at.max(now_ms + 1),
            Schedule::Every { period_ms, offset_ms } => {
                if period_ms == 0 {
                    return offset_ms;
                }
                let mut next = offset_ms;
                while next <= now_ms {
                    next += period_ms;
                }
                next
            }
            Schedule::Delayed { delay_ms } => now_ms + delay_ms,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Missed {
    /// One fire per elapsed period.
    Burst,
    /// One fire for the whole gap.
    Coalesce,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduleConfig {
    pub schedule: Schedule,
    pub missed: Missed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ScheduleEvent {
    Tick { now_ms: u64 },
    Fire { generation: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ScheduleRecord {
    Host(ScheduleEvent),
    Fired { generation: u32, at_ms: u64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduleCommand {
    pub generation: u32,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScheduleOut {
    pub records: Vec<ScheduleRecord>,
    pub commands: Vec<ScheduleCommand>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scheduler {
    pub config: ScheduleConfig,
    pub next_fire_ms: Option<u64>,
    pub generation: u32,
}

impl Scheduler {
    pub fn start(config: ScheduleConfig) -> Self {
        Self {
            next_fire_ms: Some(config.schedule.next_after(0)),
            generation: 0,
            config,
        }
    }

    pub fn apply(mut state: Self, event: ScheduleEvent, mut out: ScheduleOut) -> (Self, ScheduleOut) {
        if let ScheduleEvent::Tick { now_ms } = &event {
            let mut next = state.next_fire_ms.unwrap_or(*now_ms);
            while next <= *now_ms {
                state.generation += 1;
                out.records.push(ScheduleRecord::Fired {
                    generation: state.generation,
                    at_ms: next,
                });
                out.commands.push(ScheduleCommand {
                    generation: state.generation,
                    at_ms: next,
                });
                match state.config.missed {
                    Missed::Burst => next = state.config.schedule.next_after_exclusive(next),
                    Missed::Coalesce => {
                        next = state.config.schedule.next_after_exclusive(*now_ms);
                        break;
                    }
                }
            }
            state.next_fire_ms = Some(next);
        }
        out.records.insert(0, ScheduleRecord::Host(event));
        (state, out)
    }

    pub fn catch_up(mut state: Self, events: &[ScheduleEvent]) -> Self {
        let mut out = ScheduleOut::default();
        for event in events {
            let (next, next_out) = Self::apply(state, event.clone(), out);
            state = next;
            out = next_out;
        }
        state
    }

    pub fn replay(config: ScheduleConfig, events: &[ScheduleEvent]) -> Self {
        Self::catch_up(Self::start(config), events)
    }

    /// Fires owed at `now_ms` (pure query; does not advance state).
    pub fn owed(state: &Self, now_ms: u64) -> Vec<ScheduleCommand> {
        let mut commands = Vec::new();
        let mut next = state.next_fire_ms.unwrap_or(now_ms);
        let mut generation = state.generation;
        while next <= now_ms {
            generation += 1;
            commands.push(ScheduleCommand {
                generation,
                at_ms: next,
            });
            match state.config.missed {
                Missed::Burst => next = state.config.schedule.next_after_exclusive(next),
                Missed::Coalesce => {
                    next = state.config.schedule.next_after_exclusive(now_ms);
                    break;
                }
            }
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fanout_config() -> FanoutConfig {
        FanoutConfig::new(FanoutId::new(1))
    }

    #[test]
    fn fanout_start_expands_items_into_children() {
        let state = Fanout::start(fanout_config());
        let (state, out) = Fanout::apply(
            state,
            FanoutEvent::Start {
                items: vec![json!(1), json!(2), json!(3)],
            },
            FanoutOut::default(),
        );
        assert_eq!(state.children.len(), 3);
        assert_eq!(state.generation, 1);
        assert!(out.records[0].is_host());
    }

    #[test]
    fn fanout_owed_launches_pending_up_to_max_parallel() {
        let mut config = fanout_config();
        config.max_parallel = 2;
        let state = Fanout::start(config);
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::Start {
                items: vec![json!(1), json!(2), json!(3)],
            },
            FanoutOut::default(),
        );
        let commands = Fanout::owed(&state);
        assert_eq!(commands.len(), 2);
        assert!(commands.iter().all(|c| matches!(c, FanoutCommand::Launch { .. })));
    }

    #[test]
    fn fanout_join_satisfied_only_when_all_settle() {
        let state = Fanout::start(fanout_config());
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::Start {
                items: vec![json!("a"), json!("b")],
            },
            FanoutOut::default(),
        );
        let (state, _) = Fanout::apply(state, FanoutEvent::ChildStarted { child: ChildId::new(0) }, FanoutOut::default());
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::ChildFinished {
                child: ChildId::new(0),
                outcome: Outcome::success(json!("ok")),
            },
            FanoutOut::default(),
        );
        assert!(!state.join_satisfied());
        let (state, _) = Fanout::apply(state, FanoutEvent::ChildStarted { child: ChildId::new(1) }, FanoutOut::default());
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::ChildFinished {
                child: ChildId::new(1),
                outcome: Outcome::success(json!("ok")),
            },
            FanoutOut::default(),
        );
        assert!(state.join_satisfied());
    }

    #[test]
    fn retry_policy_backoff_is_exponential_and_capped() {
        let policy = RetryPolicy::new(4, 100, 2, 350);
        assert_eq!(policy.base_delay(1), 100);
        assert_eq!(policy.base_delay(2), 200);
        assert_eq!(policy.base_delay(3), 350);
        assert_eq!(policy.base_delay(4), 350);
        assert!(policy.allows(4));
        assert!(!policy.allows(5));
    }

    #[test]
    fn retry_policy_jitter_is_deterministic_for_seed_and_attempt() {
        let policy = RetryPolicy::new(4, 100, 2, 1_000);
        let a = policy.delay_for_attempt(2, 42, Status::Failure);
        let b = policy.delay_for_attempt(2, 42, Status::Failure);
        assert_eq!(a, b);
        assert!(a.unwrap() >= 100);
        assert_ne!(policy.delay_for_attempt(2, 43, Status::Failure), a);
    }

    #[test]
    fn retry_policy_respects_retry_on() {
        let policy = RetryPolicy::new(3, 100, 2, 1_000);
        assert!(policy.retryable(Status::Failure));
        assert!(policy.retryable(Status::TimedOut));
        assert!(!policy.retryable(Status::Success));
        assert_eq!(policy.delay_for_attempt(1, 1, Status::Success), None);
    }

    #[test]
    fn fanin_joins_only_when_all_slots_arrive() {
        let state = Fanin::start(FaninConfig::new(FanoutId::new(1), 2));
        assert!(Fanin::owed(&state).is_empty());
        let (state, _) = Fanin::apply(
            state,
            FaninEvent::Arrive {
                slot: ChildId::new(0),
                outcome: Outcome::success(json!(1)),
            },
            FaninOut::default(),
        );
        assert!(Fanin::owed(&state).is_empty());
        let (state, _) = Fanin::apply(
            state,
            FaninEvent::Arrive {
                slot: ChildId::new(1),
                outcome: Outcome::success(json!(2)),
            },
            FaninOut::default(),
        );
        assert_eq!(Fanin::owed(&state).len(), 1);
    }

    #[test]
    fn scheduler_every_fires_on_period_boundaries() {
        let config = ScheduleConfig {
            schedule: Schedule::Every {
                period_ms: 1000,
                offset_ms: 0,
            },
            missed: Missed::Burst,
        };
        let state = Scheduler::start(config);
        let (state, out) = Scheduler::apply(state, ScheduleEvent::Tick { now_ms: 2500 }, ScheduleOut::default());
        assert_eq!(state.generation, 3);
        assert_eq!(out.commands.len(), 3);
    }

    #[test]
    fn scheduler_coalesce_collapses_missed_ticks() {
        let config = ScheduleConfig {
            schedule: Schedule::Every {
                period_ms: 1000,
                offset_ms: 0,
            },
            missed: Missed::Coalesce,
        };
        let state = Scheduler::start(config);
        let (state, out) = Scheduler::apply(state, ScheduleEvent::Tick { now_ms: 2500 }, ScheduleOut::default());
        assert_eq!(state.generation, 1);
        assert_eq!(out.commands.len(), 1);
    }
}

impl FanoutRecord {
    fn is_host(&self) -> bool {
        matches!(self, Self::Host(_))
    }
}
