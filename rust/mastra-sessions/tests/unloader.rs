use mastra_sessions::unloader::{ReleaseOutcome, UnloadLedger, UnloadTiming};

const IDLE: u64 = 1_000;
const IDLE_MS: f64 = 1_000.0;

#[test]
fn timing_keeps_fractional_milliseconds_as_given() {
    assert_eq!(
        UnloadTiming::new(0.5, 0.5),
        Ok(UnloadTiming {
            idle_ms: 0.5,
            sweep_interval_ms: 0.5,
        })
    );
}

#[test]
fn timing_errors_carry_the_js_messages() {
    assert_eq!(
        UnloadTiming::new(-1.0, 10.0),
        Err(
            "idleSessionUnload.idleMs must be a non-negative number of milliseconds, got -1".into()
        )
    );
    assert_eq!(
        UnloadTiming::new(f64::INFINITY, 10.0),
        Err(
            "idleSessionUnload.idleMs must be a non-negative number of milliseconds, got Infinity"
                .into()
        )
    );
    assert_eq!(
        UnloadTiming::new(f64::NAN, 10.0),
        Err(
            "idleSessionUnload.idleMs must be a non-negative number of milliseconds, got NaN"
                .into()
        )
    );
    assert_eq!(
        UnloadTiming::new(-1e21, 10.0),
        Err(
            "idleSessionUnload.idleMs must be a non-negative number of milliseconds, got -1e+21"
                .into()
        )
    );
    assert_eq!(
        UnloadTiming::new(-1e-7, 10.0),
        Err(
            "idleSessionUnload.idleMs must be a non-negative number of milliseconds, got -1e-7"
                .into()
        )
    );
    assert_eq!(
        UnloadTiming::new(10.0, 0.0),
        Err(
            "idleSessionUnload.sweepIntervalMs must be a positive number of milliseconds, got 0"
                .into()
        )
    );
    assert_eq!(
        UnloadTiming::new(10.0, -0.0),
        Err(
            "idleSessionUnload.sweepIntervalMs must be a positive number of milliseconds, got 0"
                .into()
        )
    );
    assert_eq!(
        UnloadTiming::new(10.0, f64::NEG_INFINITY),
        Err("idleSessionUnload.sweepIntervalMs must be a positive number of milliseconds, got -Infinity".into())
    );
}

#[test]
fn zero_idle_is_accepted_and_is_release_only() {
    assert_eq!(UnloadTiming::new(0.0, 5.0).map(|t| t.idle_ms), Ok(0.0));
}

#[test]
fn sub_millisecond_idle_window_fires_at_its_fractional_deadline() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(0, 0.5, |_| false).is_empty());
    let due = ledger.plan_sweep(1, 0.5, |_| false);
    assert_eq!(due.len(), 1, "0.5 ms idle must fire after 1 ms, not never");
    assert!(!due[0].unload_when_idle);
}

#[test]
fn idle_session_is_due_only_after_idle_window() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(IDLE - 1, IDLE_MS, |_| false).is_empty());
    let due = ledger.plan_sweep(IDLE, IDLE_MS, |_| false);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].session_id, "s");
    assert_eq!(due[0].idle_since_ms, 0);
    assert!(!due[0].unload_when_idle);
}

#[test]
fn zero_idle_window_unloads_only_released_sessions() {
    let mut ledger = UnloadLedger::new();
    let generation = ledger.track("s", 0);
    assert!(ledger.plan_sweep(10 * IDLE, 0.0, |_| false).is_empty());
    assert_eq!(
        ledger.release("s"),
        ReleaseOutcome::Marked {
            generation,
            idle_since_ms: 0
        }
    );
    let due = ledger.plan_sweep(10 * IDLE, 0.0, |_| false);
    assert_eq!(due.len(), 1);
    assert!(due[0].unload_when_idle);
}

#[test]
fn in_use_session_is_never_due_and_has_activity_refreshed() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(5 * IDLE, IDLE_MS, |_| true).is_empty());
    // activity refreshed at sweep time, so it is not idle yet
    assert!(
        ledger
            .plan_sweep(5 * IDLE + IDLE - 1, IDLE_MS, |_| false)
            .is_empty()
    );
}

#[test]
fn watcher_keeps_session_loaded_and_its_release_refreshes_activity() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    ledger.watch("s");
    assert!(ledger.plan_sweep(10 * IDLE, IDLE_MS, |_| false).is_empty());
    ledger.unwatch("s", 10 * IDLE);
    assert!(
        ledger
            .plan_sweep(10 * IDLE + IDLE - 1, IDLE_MS, |_| false)
            .is_empty()
    );
    assert_eq!(ledger.plan_sweep(11 * IDLE, IDLE_MS, |_| false).len(), 1);
}

#[test]
fn watch_before_load_is_adopted_on_track() {
    let mut ledger = UnloadLedger::new();
    ledger.watch("s");
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(10 * IDLE, IDLE_MS, |_| false).is_empty());
    ledger.unwatch("s", 10 * IDLE);
    assert_eq!(ledger.plan_sweep(11 * IDLE, IDLE_MS, |_| false).len(), 1);
}

#[test]
fn agent_start_cancels_pending_release() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    ledger.release("s");
    ledger.agent_started("s", 5);
    let due = ledger.plan_sweep(6, 0.0, |_| false);
    assert!(due.is_empty());
}

#[test]
fn release_of_unknown_session_is_not_loaded() {
    let mut ledger = UnloadLedger::new();
    assert_eq!(ledger.release("missing"), ReleaseOutcome::NotLoaded);
}

#[test]
fn untracked_session_ignores_touch_and_is_not_loaded() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    ledger.untrack("s");
    assert!(!ledger.is_loaded("s"));
    ledger.touch("s", 5);
    assert!(!ledger.is_loaded("s"), "touch never loads a session");
}

#[test]
fn unload_refused_when_session_became_active_or_in_use() {
    let mut ledger = UnloadLedger::new();
    let generation = ledger.track("s", 0);
    let due = ledger.plan_sweep(IDLE, IDLE_MS, |_| false);
    let idle_since = due[0].idle_since_ms;
    assert!(
        !ledger.begin_unload("s", generation, idle_since, true),
        "in use refuses"
    );
    ledger.touch("s", IDLE + 1);
    assert!(
        !ledger.begin_unload("s", generation, idle_since, false),
        "activity since judgement refuses"
    );
}

#[test]
fn begin_unload_is_exclusive_until_end() {
    let mut ledger = UnloadLedger::new();
    let generation = ledger.track("s", 0);
    assert!(ledger.begin_unload("s", generation, 0, false));
    assert!(
        !ledger.begin_unload("s", generation, 0, false),
        "already unloading"
    );
    assert!(
        ledger.plan_sweep(10 * IDLE, IDLE_MS, |_| false).is_empty(),
        "unloading session is not swept again"
    );
    ledger.end_unload("s", generation);
    assert!(ledger.begin_unload("s", generation, 0, false));
}

#[test]
fn reloaded_session_under_same_id_is_a_new_generation() {
    let mut ledger = UnloadLedger::new();
    let old = ledger.track("s", 10);
    ledger.untrack("s");
    let new = ledger.track("s", 10);
    assert_ne!(old, new);
    assert!(
        !ledger.is_current("s", old, 10),
        "a check judged on the old load cannot pass for the reloaded one"
    );
    assert!(!ledger.begin_unload("s", old, 10, false));
    ledger.untrack_generation("s", old);
    assert!(
        ledger.is_loaded("s"),
        "stale untrack leaves the reload alone"
    );
    ledger.untrack_generation("s", new);
    assert!(!ledger.is_loaded("s"));
}

#[test]
fn unload_when_idle_is_read_per_generation() {
    let mut ledger = UnloadLedger::new();
    let generation = ledger.track("s", 0);
    assert!(!ledger.unload_when_idle("s", generation));
    ledger.release("s");
    assert!(ledger.unload_when_idle("s", generation));
    assert!(!ledger.unload_when_idle("s", generation + 1));
}

#[test]
fn defer_running_refreshes_only_an_unchanged_stamp() {
    let mut ledger = UnloadLedger::new();
    let generation = ledger.track("s", 0);
    // stamp unchanged since judged idle at 0: deferral refreshes it to 2*IDLE
    ledger.defer_running("s", generation, 0, 2 * IDLE);
    assert!(
        ledger
            .plan_sweep(2 * IDLE + IDLE - 1, IDLE_MS, |_| false)
            .is_empty()
    );
    // stamp moved on since judged: deferral must not overwrite the newer activity
    ledger.touch("s", 3 * IDLE);
    ledger.defer_running("s", generation, 2 * IDLE, 9 * IDLE);
    assert!(
        ledger
            .plan_sweep(4 * IDLE - 1, IDLE_MS, |_| false)
            .is_empty()
    );
    assert_eq!(ledger.plan_sweep(4 * IDLE, IDLE_MS, |_| false).len(), 1);
}
