//! Integration tests for the Hatchet fan-out / fan-in, retry and
//! scheduling patterns in `engine/fanout.rs` (pure-core, deterministic).

#[path = "../src/engine/fanout.rs"]
mod fanout;

use fanout::*;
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
    assert!(matches!(out.records[0], FanoutRecord::Host(_)));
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
    assert!(commands
        .iter()
        .all(|c| matches!(c, FanoutCommand::Launch { .. })));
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
        FanoutEvent::ChildStarted { child: ChildId::new(0) },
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
        FanoutEvent::ChildStarted { child: ChildId::new(1) },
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
fn fanout_fail_fast_marks_band_failed_on_first_failure() {
    let mut config = fanout_config();
    config.fail_fast = true;
    let state = Fanout::start(config);
    let (state, out) = Fanout::apply(
        state,
        FanoutEvent::Start {
            items: vec![json!(1), json!(2)],
        },
        FanoutOut::default(),
    );
    let (state, _) = Fanout::apply(
        state,
        FanoutEvent::ChildStarted { child: ChildId::new(0) },
        FanoutOut::default(),
    );
    let (state, out) = Fanout::apply(
        state,
        FanoutEvent::ChildFinished {
            child: ChildId::new(0),
            outcome: Outcome::failure(json!("boom")),
        },
        FanoutOut::default(),
    );
    assert!(state.failed_fast);
    assert!(out.commands.iter().any(|c| matches!(c, FanoutCommand::FailFast { .. })));
}

#[test]
fn fanout_replay_is_deterministic() {
    let events = vec![
        FanoutEvent::Start {
            items: vec![json!(1), json!(2)],
        },
        FanoutEvent::ChildStarted { child: ChildId::new(0) },
        FanoutEvent::ChildFinished {
            child: ChildId::new(0),
            outcome: Outcome::success(json!("ok")),
        },
        FanoutEvent::ChildStarted { child: ChildId::new(1) },
        FanoutEvent::ChildFinished {
            child: ChildId::new(1),
            outcome: Outcome::success(json!("ok")),
        },
    ];
    let first = Fanout::replay(fanout_config(), &events).unwrap();
    let second = Fanout::replay(fanout_config(), &events).unwrap();
    assert_eq!(first.children.len(), second.children.len());
    assert!(first.join_satisfied());
    assert!(second.join_satisfied());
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
    assert!(!policy.allows(0));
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
fn fanin_quorum_joins_after_threshold() {
    let mut config = FaninConfig::new(FanoutId::new(1), 3);
    config.join = JoinPolicy::Quorum(2);
    let state = Fanin::start(config);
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

#[test]
fn scheduler_delayed_fires_once_after_delay() {
    let config = ScheduleConfig {
        schedule: Schedule::Delayed { delay_ms: 500 },
        missed: Missed::Burst,
    };
    let state = Scheduler::start(config);
    let (state, out) = Scheduler::apply(
        state,
        ScheduleEvent::Tick { now_ms: 499 },
        ScheduleOut::default(),
    );
    assert_eq!(state.generation, 0);
    assert!(out.commands.is_empty());
    let (state, out) = Scheduler::apply(
        state,
        ScheduleEvent::Tick { now_ms: 500 },
        ScheduleOut::default(),
    );
    assert_eq!(state.generation, 1);
    assert_eq!(out.commands.len(), 1);
}

#[test]
fn scheduler_owed_is_pure_query() {
    let config = ScheduleConfig {
        schedule: Schedule::Every {
            period_ms: 1000,
            offset_ms: 0,
        },
        missed: Missed::Burst,
    };
    let state = Scheduler::start(config);
    let owed = Scheduler::owed(&state, 2500);
    assert_eq!(owed.len(), 3);
    // Pure query: state unchanged.
    assert_eq!(state.generation, 0);
}
