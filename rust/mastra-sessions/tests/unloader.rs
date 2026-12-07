use mastra_sessions::unloader::{ReleaseOutcome, UnloadLedger, UnloadTiming};

const IDLE: u64 = 1_000;

#[test]
fn timing_rejects_what_the_js_constructor_rejects() {
    assert!(UnloadTiming::new(-1.0, 10.0).is_err());
    assert!(UnloadTiming::new(f64::NAN, 10.0).is_err());
    assert!(UnloadTiming::new(10.0, 0.0).is_err());
    assert_eq!(UnloadTiming::new(0.0, 5.0).map(|t| t.idle_ms), Ok(0));
}

#[test]
fn idle_session_is_due_only_after_idle_window() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(IDLE - 1, IDLE, |_| false).is_empty());
    let due = ledger.plan_sweep(IDLE, IDLE, |_| false);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].session_id, "s");
    assert_eq!(due[0].idle_since_ms, 0);
    assert!(!due[0].unload_when_idle);
}

#[test]
fn zero_idle_window_unloads_only_released_sessions() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(10 * IDLE, 0, |_| false).is_empty());
    assert_eq!(
        ledger.release("s"),
        ReleaseOutcome::Marked { idle_since_ms: 0 }
    );
    let due = ledger.plan_sweep(10 * IDLE, 0, |_| false);
    assert_eq!(due.len(), 1);
    assert!(due[0].unload_when_idle);
}

#[test]
fn in_use_session_is_never_due_and_has_activity_refreshed() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(5 * IDLE, IDLE, |_| true).is_empty());
    // activity refreshed at sweep time, so it is not idle yet
    assert!(
        ledger
            .plan_sweep(5 * IDLE + IDLE - 1, IDLE, |_| false)
            .is_empty()
    );
}

#[test]
fn watcher_keeps_session_loaded_and_its_release_refreshes_activity() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    ledger.watch("s");
    assert!(ledger.plan_sweep(10 * IDLE, IDLE, |_| false).is_empty());
    ledger.unwatch("s", 10 * IDLE);
    assert!(
        ledger
            .plan_sweep(10 * IDLE + IDLE - 1, IDLE, |_| false)
            .is_empty()
    );
    assert_eq!(ledger.plan_sweep(11 * IDLE, IDLE, |_| false).len(), 1);
}

#[test]
fn watch_before_load_is_adopted_on_track() {
    let mut ledger = UnloadLedger::new();
    ledger.watch("s");
    ledger.track("s", 0);
    assert!(ledger.plan_sweep(10 * IDLE, IDLE, |_| false).is_empty());
    ledger.unwatch("s", 10 * IDLE);
    assert_eq!(ledger.plan_sweep(11 * IDLE, IDLE, |_| false).len(), 1);
}

#[test]
fn agent_start_cancels_pending_release() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    ledger.release("s");
    ledger.agent_started("s", 5);
    let due = ledger.plan_sweep(6, 0, |_| false);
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
    ledger.track("s", 0);
    let due = ledger.plan_sweep(IDLE, IDLE, |_| false);
    let idle_since = due[0].idle_since_ms;
    assert!(
        !ledger.begin_unload("s", idle_since, true),
        "in use refuses"
    );
    ledger.touch("s", IDLE + 1);
    assert!(
        !ledger.begin_unload("s", idle_since, false),
        "activity since judgement refuses"
    );
}

#[test]
fn begin_unload_is_exclusive_until_end() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    assert!(ledger.begin_unload("s", 0, false));
    assert!(!ledger.begin_unload("s", 0, false), "already unloading");
    assert!(
        ledger.plan_sweep(10 * IDLE, IDLE, |_| false).is_empty(),
        "unloading session is not swept again"
    );
    ledger.end_unload("s");
    assert!(ledger.begin_unload("s", 0, false));
}

#[test]
fn defer_running_refreshes_only_an_unchanged_stamp() {
    let mut ledger = UnloadLedger::new();
    ledger.track("s", 0);
    // stamp unchanged since judged idle at 0: deferral refreshes it to 2*IDLE
    ledger.defer_running("s", 0, 2 * IDLE);
    assert!(
        ledger
            .plan_sweep(2 * IDLE + IDLE - 1, IDLE, |_| false)
            .is_empty()
    );
    // stamp moved on since judged: deferral must not overwrite the newer activity
    ledger.touch("s", 3 * IDLE);
    ledger.defer_running("s", 2 * IDLE, 9 * IDLE);
    assert!(ledger.plan_sweep(4 * IDLE - 1, IDLE, |_| false).is_empty());
    assert_eq!(ledger.plan_sweep(4 * IDLE, IDLE, |_| false).len(), 1);
}
