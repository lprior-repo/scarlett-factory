use serde::{Deserialize, Serialize};
use serde_json::Value;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinPolicy {
    All,
    Quorum(usize),
    Any,
}

impl JoinPolicy {
    pub fn satisfied(self, done: usize, total: usize) -> bool {
        assert!(done <= total);
        match self {
            Self::All => done == total,
            Self::Quorum(n) => done >= n,
            Self::Any => done >= 1,
        }
    }
}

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
    Full,
    Equal,
}

impl RetryPolicy {
    pub fn new(max_attempts: u32, initial_ms: u64, factor: u64, max_ms: u64) -> Self {
        let policy = Self {
            max_attempts: max_attempts.max(1),
            initial_ms,
            factor,
            max_ms,
            jitter: Jitter::Full,
            retry_on: vec![Status::Failure, Status::TimedOut],
        };
        assert!(policy.max_attempts > 0);
        assert!(policy.retry_on.contains(&Status::Failure));
        policy
    }

    pub fn never() -> Self {
        let policy = Self {
            max_attempts: 1,
            initial_ms: 0,
            factor: 1,
            max_ms: 0,
            jitter: Jitter::None,
            retry_on: vec![],
        };
        assert_eq!(policy.max_attempts, 1);
        assert!(policy.retry_on.is_empty());
        policy
    }

    pub fn allows(&self, attempt: u32) -> bool {
        if attempt == 0 {
            return false;
        }
        assert!(attempt >= 1);
        assert!(self.max_attempts > 0);
        attempt <= self.max_attempts
    }

    pub fn retryable(&self, status: Status) -> bool {
        self.retry_on.contains(&status)
    }

    pub fn base_delay(&self, attempt: u32) -> u64 {
        if attempt == 0 {
            return 0;
        }
        let Some(retry_index) = attempt.checked_sub(1) else {
            panic!("retry attempt underflow");
        };
        let delay = bounded_delay(
            self.initial_ms,
            self.factor,
            u64::from(retry_index),
            self.max_ms,
        );
        assert!(delay <= self.max_ms);
        delay
    }

    pub fn delay_for_attempt(&self, attempt: u32, seed: u64, status: Status) -> Option<u64> {
        if !self.allows(attempt) || !self.retryable(status) {
            return None;
        }
        assert!(attempt >= 1);
        assert!(self.retryable(status));
        let base = self.base_delay(attempt);
        let half = base / 2;
        let Some(jitter_bound) = half.checked_add(1) else {
            panic!("jitter bound overflow");
        };
        let draw = splitmix64(seed ^ u64::from(attempt).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let delay = match self.jitter {
            Jitter::None => base,
            Jitter::Full => half + (draw % jitter_bound),
            Jitter::Equal => half + (draw % jitter_bound),
        };
        assert!(delay >= half);
        assert!(delay <= base);
        Some(delay)
    }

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
    let max_steps: u32 = 64;
    for step in 0..max_steps {
        assert!(step < max_steps);
        if power == 0 || result >= cap {
            break;
        }
        if power & 1 != 0 {
            result = bounded_mul(result, base, cap);
        }
        power >>= 1;
        if power != 0 {
            base = bounded_mul(base, base, cap);
        }
    }
    if power != 0 {
        assert!(result >= cap);
    }
    assert!(result <= cap);
    result
}

fn bounded_mul(left: u64, right: u64, cap: u64) -> u64 {
    let product = left.checked_mul(right);
    let result = match product {
        Some(value) => value.min(cap),
        None => cap,
    };
    assert!(result <= cap);
    if result != 0 {
        assert!(left > 0);
        assert!(right > 0);
    }
    result
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_4486_4098_27F9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_41C6_2B27_8015);
    x ^ (x >> 31)
}

fn child_id_from_index(index: usize) -> ChildId {
    let Ok(id) = u32::try_from(index) else {
        panic!("child index exceeds u32");
    };
    ChildId::new(id)
}

fn child_index(child: ChildId) -> usize {
    let Ok(index) = usize::try_from(child.get()) else {
        panic!("child id does not fit usize");
    };
    index
}

fn id_matches_index(id: ChildId, index: usize) -> bool {
    let Ok(expected) = u32::try_from(index) else {
        return false;
    };
    id.get() == expected
}

fn add_time(left: u64, right: u64) -> u64 {
    let Some(value) = left.checked_add(right) else {
        panic!("time addition overflow");
    };
    assert!(value >= left);
    assert!(value >= right);
    value
}

fn every_next(now_ms: u64, offset_ms: u64, period_ms: u64, exclusive: bool) -> u64 {
    assert!(period_ms > 0);
    let mut next = offset_ms;
    if next < now_ms {
        let Some(delta) = now_ms.checked_sub(next) else {
            panic!("schedule subtraction overflow");
        };
        let quotient = delta / period_ms;
        let remainder = delta % period_ms;
        let mut steps = quotient;
        if remainder != 0 {
            let Some(incremented) = steps.checked_add(1) else {
                panic!("schedule step overflow");
            };
            steps = incremented;
        }
        let Some(distance) = steps.checked_mul(period_ms) else {
            panic!("schedule distance overflow");
        };
        next = add_time(offset_ms, distance);
    }
    if exclusive {
        if next == now_ms {
            next = add_time(next, period_ms);
        }
    }
    assert!(next >= offset_ms);
    if exclusive {
        assert!(next > now_ms);
    } else {
        assert!(next >= now_ms);
    }
    next
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FanoutConfig {
    pub id: FanoutId,
    pub max_parallel: usize,
    pub fail_fast: bool,
    pub join: JoinPolicy,
    pub retry: RetryPolicy,
}

impl FanoutConfig {
    pub fn new(id: FanoutId) -> Self {
        let config = Self {
            id,
            max_parallel: usize::MAX,
            fail_fast: false,
            join: JoinPolicy::All,
            retry: RetryPolicy::new(3, 100, 2, 1_000),
        };
        assert!(config.max_parallel > 0);
        assert!(config.retry.max_attempts > 0);
        config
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

impl FanoutRecord {
    fn is_host(&self) -> bool {
        matches!(self, Self::Host(_))
    }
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChildState {
    Pending,
    Running,
    Done,
    Failed,
}

impl Fanout {
    pub fn start(config: FanoutConfig) -> Self {
        let state = Self {
            config,
            children: Vec::new(),
            generation: 0,
            failed_fast: false,
            joined: false,
        };
        assert!(state.children.is_empty());
        assert!(!state.failed_fast);
        assert!(!state.joined);
        state
    }

    pub fn apply(mut state: Self, event: FanoutEvent, mut out: FanoutOut) -> (Self, FanoutOut) {
        assert!(state.config.retry.max_attempts > 0);
        assert!(state.children.iter().all(|child| child.attempt > 0));
        assert_fanout_invariants(&state);
        match &event {
            FanoutEvent::Start { items } => apply_start(&mut state, items),
            FanoutEvent::ChildStarted { child } => apply_child_started(&mut state, *child),
            FanoutEvent::ChildFinished { child, outcome } => {
                apply_child_finished(&mut state, *child, outcome, &mut out)
            }
            FanoutEvent::ChildRetried { child } => apply_child_retried(&mut state, *child),
        }
        assert!(state.config.retry.max_attempts > 0);
        assert_fanout_invariants(&state);
        out.records.insert(0, FanoutRecord::Host(event));
        (state, out)
    }

    pub fn catch_up(mut state: Self, events: &[FanoutEvent]) -> Result<Self, FanoutError> {
        let mut out = FanoutOut {
            records: Vec::new(),
            commands: Vec::new(),
        };
        for index in 0..events.len() {
            let event = match events.get(index) {
                Some(event) => event,
                None => panic!("event bounds"),
            };
            let (next_state, next_out) = Self::apply(state, event.clone(), out);
            state = next_state;
            out = next_out;
            if !state.valid() {
                return Err(FanoutError::InvalidEvent(event.clone()));
            }
        }
        Ok(state)
    }

    pub fn replay(config: FanoutConfig, events: &[FanoutEvent]) -> Result<Self, FanoutError> {
        let state = Self::catch_up(Self::start(config), events)?;
        assert!(state.config.retry.max_attempts > 0);
        Ok(state)
    }

    pub fn owed(state: &Self) -> Vec<FanoutCommand> {
        assert!(state.config.retry.max_attempts > 0);
        assert_fanout_invariants(state);
        if state.joined {
            return Vec::new();
        }
        if state.failed_fast {
            let commands = state
                .children
                .iter()
                .filter(|child| child.state == ChildState::Failed)
                .map(|child| FanoutCommand::FailFast { child: child.id })
                .collect::<Vec<_>>();
            assert!(commands.len() <= state.children.len());
            return commands;
        }
        let mut commands = state.launch_pending();
        if state.join_satisfied() {
            let results = state
                .children
                .iter()
                .filter_map(|child| child.outcome.clone())
                .collect::<Vec<_>>();
            assert!(results.len() <= state.children.len());
            commands.push(FanoutCommand::Join { results });
        }
        assert!(state.config.retry.max_attempts > 0);
        assert_fanout_invariants(state);
        commands
    }

    pub fn join_satisfied(&self) -> bool {
        let done = self
            .children
            .iter()
            .filter(|child| matches!(child.state, ChildState::Done | ChildState::Failed))
            .count();
        assert!(done <= self.children.len());
        self.config.join.satisfied(done, self.children.len())
    }

    fn valid(&self) -> bool {
        self.children
            .iter()
            .enumerate()
            .all(|(index, child)| id_matches_index(child.id, index))
    }

    fn launch_pending(&self) -> Vec<FanoutCommand> {
        let mut active = self
            .children
            .iter()
            .filter(|child| child.state == ChildState::Running)
            .count();
        let mut commands = Vec::new();
        for child in &self.children {
            if child.state == ChildState::Pending && active < self.config.max_parallel {
                let Some(next_active) = active.checked_add(1) else {
                    panic!("active child overflow");
                };
                active = next_active;
                commands.push(FanoutCommand::Launch {
                    child: child.id,
                    item: child.item.clone(),
                });
            }
        }
        assert!(active <= self.config.max_parallel);
        assert!(commands.len() <= self.children.len());
        commands
    }
}

fn assert_fanout_invariants(state: &Fanout) {
    let running = state
        .children
        .iter()
        .filter(|child| child.state == ChildState::Running)
        .count();
    assert!(running <= state.config.max_parallel);
    assert!(state.children.len() >= running);
}

fn apply_start(state: &mut Fanout, items: &[Value]) {
    if !state.children.is_empty() {
        return;
    }
    let Some(generation) = state.generation.checked_add(1) else {
        panic!("generation overflow");
    };
    state.generation = generation;
    state.children = items
        .iter()
        .enumerate()
        .map(|(index, item)| Child {
            id: child_id_from_index(index),
            item: item.clone(),
            state: ChildState::Pending,
            outcome: None,
            attempt: 1,
        })
        .collect();
    assert_eq!(state.children.len(), items.len());
}

fn apply_child_started(state: &mut Fanout, child: ChildId) {
    let index = child_index(child);
    let Some(current) = state.children.get_mut(index) else {
        return;
    };
    assert!(current.state == ChildState::Pending);
    current.state = ChildState::Running;
}

fn apply_child_finished(
    state: &mut Fanout,
    child: ChildId,
    outcome: &Outcome,
    out: &mut FanoutOut,
) {
    let index = child_index(child);
    let Some(current) = state.children.get_mut(index) else {
        return;
    };
    assert!(current.state == ChildState::Running);
    current.outcome = Some(outcome.clone());
    current.state = if outcome.status.success() {
        ChildState::Done
    } else {
        ChildState::Failed
    };
    if current.state == ChildState::Failed && state.config.fail_fast {
        state.failed_fast = true;
        out.records.push(FanoutRecord::FailedFast { child });
        out.commands.push(FanoutCommand::FailFast { child });
    }
}

fn apply_child_retried(state: &mut Fanout, child: ChildId) {
    let index = child_index(child);
    let Some(current) = state.children.get_mut(index) else {
        return;
    };
    if current.state != ChildState::Failed {
        return;
    }
    let Some(next) = current.attempt.checked_add(1) else {
        panic!("attempt overflow");
    };
    if !state.config.retry.allows(next) {
        return;
    }
    current.attempt = next;
    current.state = ChildState::Pending;
    assert!(current.state == ChildState::Pending);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaninConfig {
    pub id: FanoutId,
    pub expected: usize,
    pub join: JoinPolicy,
    pub retry: RetryPolicy,
}

impl FaninConfig {
    pub fn new(id: FanoutId, expected: usize) -> Self {
        let config = Self {
            id,
            expected,
            join: JoinPolicy::All,
            retry: RetryPolicy::new(3, 100, 2, 1_000),
        };
        assert!(config.retry.max_attempts > 0);
        config
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FaninOut {
    pub records: Vec<FaninRecord>,
    pub commands: Vec<FaninCommand>,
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
        let expected = config.expected;
        let slots = (0..expected)
            .map(|index| Slot {
                id: child_id_from_index(index),
                state: SlotState::Pending,
                outcome: None,
                attempt: 1,
            })
            .collect();
        let state = Self {
            slots,
            config,
            joined: false,
        };
        assert_eq!(state.slots.len(), expected);
        assert!(state.slots.iter().all(|slot| slot.attempt > 0));
        state
    }

    pub fn apply(mut state: Self, event: FaninEvent, mut out: FaninOut) -> (Self, FaninOut) {
        assert!(state.config.retry.max_attempts > 0);
        assert!(state.slots.iter().all(|slot| slot.attempt > 0));
        match &event {
            FaninEvent::Arrive { slot, outcome } => apply_arrive(&mut state, *slot, outcome),
            FaninEvent::Retry { slot } => apply_retry(&mut state, *slot),
            FaninEvent::Reset => {
                let config = state.config.clone();
                state = Self::start(config);
            }
        }
        assert!(state.config.retry.max_attempts > 0);
        assert!(state.slots.iter().all(|slot| slot.attempt > 0));
        out.records.insert(0, FaninRecord::Host(event));
        (state, out)
    }

    pub fn catch_up(mut state: Self, events: &[FaninEvent]) -> Result<Self, FanoutError> {
        let mut out = FaninOut {
            records: Vec::new(),
            commands: Vec::new(),
        };
        for event in events {
            let (next_state, next_out) = Self::apply(state, event.clone(), out);
            state = next_state;
            out = next_out;
        }
        Ok(state)
    }

    pub fn owed(state: &Self) -> Vec<FaninCommand> {
        assert!(state.config.retry.max_attempts > 0);
        assert!(state.slots.iter().all(|slot| slot.attempt > 0));
        if state.joined {
            return Vec::new();
        }
        let done = state
            .slots
            .iter()
            .filter(|slot| matches!(slot.state, SlotState::Done | SlotState::Failed))
            .count();
        if state.config.join.satisfied(done, state.slots.len()) {
            let results = state
                .slots
                .iter()
                .filter_map(|slot| slot.outcome.clone())
                .collect::<Vec<_>>();
            vec![FaninCommand::Join { results }]
        } else {
            Vec::new()
        }
    }
}

fn apply_arrive(state: &mut Fanin, slot: ChildId, outcome: &Outcome) {
    let index = child_index(slot);
    let Some(current) = state.slots.get_mut(index) else {
        return;
    };
    if current.state != SlotState::Pending {
        return;
    }
    current.outcome = Some(outcome.clone());
    current.state = if outcome.status.success() {
        SlotState::Done
    } else {
        SlotState::Failed
    };
}

fn apply_retry(state: &mut Fanin, slot: ChildId) {
    let index = child_index(slot);
    let Some(current) = state.slots.get_mut(index) else {
        return;
    };
    if current.state != SlotState::Failed {
        return;
    }
    let Some(next) = current.attempt.checked_add(1) else {
        panic!("attempt overflow");
    };
    if !state.config.retry.allows(next) {
        return;
    }
    current.attempt = next;
    current.state = SlotState::Pending;
}

#[derive(Debug, thiserror::Error)]
pub enum FanoutError {
    #[error("invalid fanout event: {0:?}")]
    InvalidEvent(FanoutEvent),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Schedule {
    At(u64),
    Every { period_ms: u64, offset_ms: u64 },
    Delayed { delay_ms: u64 },
}

impl Schedule {
    pub fn next_after(&self, now_ms: u64) -> u64 {
        match *self {
            Schedule::At(at) => at,
            Schedule::Every {
                period_ms,
                offset_ms,
            } => {
                if period_ms == 0 {
                    return offset_ms;
                }
                every_next(now_ms, offset_ms, period_ms, false)
            }
            Schedule::Delayed { delay_ms } => add_time(now_ms, delay_ms),
        }
    }

    pub fn next_after_exclusive(&self, now_ms: u64) -> u64 {
        match *self {
            Schedule::At(at) => at.max(add_time(now_ms, 1)),
            Schedule::Every {
                period_ms,
                offset_ms,
            } => {
                if period_ms == 0 {
                    return offset_ms;
                }
                every_next(now_ms, offset_ms, period_ms, true)
            }
            Schedule::Delayed { delay_ms } => add_time(now_ms, delay_ms),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Missed {
    Burst,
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
        let next_fire_ms = config.schedule.next_after(0);
        let state = Self {
            next_fire_ms: Some(next_fire_ms),
            generation: 0,
            config,
        };
        assert!(state.next_fire_ms.is_some());
        assert_eq!(state.generation, 0);
        state
    }

    pub fn apply(
        mut state: Self,
        event: ScheduleEvent,
        mut out: ScheduleOut,
    ) -> (Self, ScheduleOut) {
        if let ScheduleEvent::Tick { now_ms } = &event {
            let mut next = match state.next_fire_ms {
                Some(next) => next,
                None => *now_ms,
            };
            let mut generation = state.generation;
            let max_steps: u32 = 64;
            for _step in 0..max_steps {
                if next > *now_ms {
                    break;
                }
                let Some(next_generation) = generation.checked_add(1) else {
                    panic!("generation overflow");
                };
                generation = next_generation;
                out.records.push(ScheduleRecord::Fired {
                    generation,
                    at_ms: next,
                });
                out.commands.push(ScheduleCommand {
                    generation,
                    at_ms: next,
                });
                match state.config.missed {
                    Missed::Burst => {
                        next = state.config.schedule.next_after_exclusive(next);
                    }
                    Missed::Coalesce => {
                        next = state.config.schedule.next_after_exclusive(*now_ms);
                        break;
                    }
                }
            }
            assert!(next > *now_ms);
            state.generation = generation;
            state.next_fire_ms = Some(next);
        }
        out.records.insert(0, ScheduleRecord::Host(event));
        (state, out)
    }

    pub fn catch_up(mut state: Self, events: &[ScheduleEvent]) -> Self {
        let mut out = ScheduleOut {
            records: Vec::new(),
            commands: Vec::new(),
        };
        for event in events {
            let (next_state, next_out) = Self::apply(state, event.clone(), out);
            state = next_state;
            out = next_out;
        }
        state
    }

    pub fn replay(config: ScheduleConfig, events: &[ScheduleEvent]) -> Self {
        Self::catch_up(Self::start(config), events)
    }

    pub fn owed(state: &Self, now_ms: u64) -> Vec<ScheduleCommand> {
        let mut commands = Vec::new();
        let mut next = match state.next_fire_ms {
            Some(next) => next,
            None => now_ms,
        };
        let mut generation = state.generation;
        let span = match now_ms.checked_sub(next) {
            Some(delta) => delta,
            None => 0,
        };
        for _ in 0..=span {
            if next > now_ms {
                break;
            }
            let Some(next_generation) = generation.checked_add(1) else {
                panic!("generation overflow");
            };
            generation = next_generation;
            commands.push(ScheduleCommand {
                generation,
                at_ms: next,
            });
            match state.config.missed {
                Missed::Burst => {
                    next = state.config.schedule.next_after_exclusive(next);
                }
                Missed::Coalesce => {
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
        assert!(out.records.get(0).is_some_and(|record| record.is_host()));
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
        assert!(
            commands
                .iter()
                .all(|command| matches!(command, FanoutCommand::Launch { .. }))
        );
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
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::ChildStarted {
                child: ChildId::new(0),
            },
            FanoutOut::default(),
        );
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::ChildFinished {
                child: ChildId::new(0),
                outcome: Outcome::success(json!("ok")),
            },
            FanoutOut::default(),
        );
        assert!(!state.join_satisfied());
        let (state, _) = Fanout::apply(
            state,
            FanoutEvent::ChildStarted {
                child: ChildId::new(1),
            },
            FanoutOut::default(),
        );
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
        assert!(matches!(a, Some(delay) if delay >= 100));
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
        let (state, out) = Scheduler::apply(
            state,
            ScheduleEvent::Tick { now_ms: 2500 },
            ScheduleOut::default(),
        );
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
        let (state, out) = Scheduler::apply(
            state,
            ScheduleEvent::Tick { now_ms: 2500 },
            ScheduleOut::default(),
        );
        assert_eq!(state.generation, 1);
        assert_eq!(out.commands.len(), 1);
    }
}
