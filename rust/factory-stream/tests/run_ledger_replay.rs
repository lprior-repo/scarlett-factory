//! Replays `run-ledger.jsonl`: the call sequence, results and warning counts
//! of `session/run-audit.js` driven through its exported functions against a
//! fake open-run ledger (captured by `/tmp/stream-capture/ledger.mjs`, method
//! in rust/MAP.md). The Rust `RunAudit` runs against the same fake and must
//! make the same calls in the same order with the same results.

mod common;
#[path = "run_ledger_replay/ledger_double.rs"]
mod ledger_double;

use std::error::Error;

use common::{TestResult, ensure_eq, load_fixture};
use factory_stream::run_audit_session::{RunAudit, SessionEvent};
use factory_stream::run_ledger::Run;
use ledger_double::{AuditAnswer, Handle, NOW};
use serde_json::{Value, json};

const OLD: i64 = NOW - 60_000;

/// A run as the capture builds it: the shared base fields, then `extra`.
fn run_value(kickoff: &str, extra: &[(&str, Value)]) -> Value {
    let mut run = json!({
        "bindingId": "b1", "role": "builder", "startedBy": "u1", "orgId": "org-a",
        "factoryProjectId": "p1", "workItemId": "w1", "workItemName": "Item",
        "sessionId": "s1", "threadId": "thread-1", "branch": "main", "kickoffId": kickoff,
    });
    for (key, value) in extra {
        run[*key] = value.clone();
    }
    run
}

fn run(kickoff: &str, extra: &[(&str, Value)]) -> Result<Run, Box<dyn Error>> {
    match run_value(kickoff, extra) {
        Value::Object(map) => Ok(Run(map)),
        _ => Err("run is not an object".into()),
    }
}

fn usage(audit: &mut RunAudit, value: Value) {
    audit.observe_event(SessionEvent::UsageUpdate(value));
}

fn agent_end(audit: &mut RunAudit, reason: &str) {
    audit.observe_event(SessionEvent::AgentEnd {
        reason: Some(reason.to_owned()),
    });
}

/// The audit a scenario drives: every port is the one shared fake.
fn audit_over(handle: &Handle) -> RunAudit {
    RunAudit::new(
        Box::new(handle.clone()),
        Box::new(handle.clone()),
        Box::new(handle.clone()),
        Box::new(handle.clone()),
    )
}

/// What a scenario produced: the port calls, its result, its warning count.
struct Outcome {
    calls: Value,
    results: Value,
    warnings: usize,
}

fn outcome(handle: &Handle, audit: &RunAudit, results: Value) -> Outcome {
    Outcome {
        calls: handle.calls(),
        results,
        warnings: audit.warnings().len(),
    }
}

fn completed_single_run() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", None);
    usage(
        &mut audit,
        json!({"promptTokens": 10, "completionTokens": 4, "totalTokens": 14, "cachedInputTokens": 2, "bogus": "x"}),
    );
    usage(
        &mut audit,
        json!({"promptTokens": 5, "completionTokens": 1, "totalTokens": 6, "reasoningTokens": 3}),
    );
    agent_end(&mut audit, "completed");
    Ok(outcome(&handle, &audit, Value::Null))
}

fn shared_turn_across_two_runs() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", None);
    audit.record_run_start(run("k2", &[])?, "user", None);
    usage(&mut audit, json!({"promptTokens": 7, "totalTokens": 7}));
    agent_end(&mut audit, "completed");
    Ok(outcome(&handle, &audit, Value::Null))
}

fn refused_record_keeps_usage_for_retry() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.queue_audit(&[AuditAnswer::Accept(true), AuditAnswer::Accept(false)]);
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", None);
    usage(&mut audit, json!({"promptTokens": 3}));
    agent_end(&mut audit, "error");
    audit.record_run_start(run("k2", &[])?, "user", None);
    usage(&mut audit, json!({"promptTokens": 8}));
    agent_end(&mut audit, "completed");
    Ok(outcome(&handle, &audit, Value::Null))
}

fn suspended_end_records_nothing() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", None);
    usage(&mut audit, json!({"promptTokens": 9}));
    agent_end(&mut audit, "suspended");
    Ok(outcome(&handle, &audit, Value::Null))
}

fn already_ended_elsewhere_is_unreported() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", None);
    usage(&mut audit, json!({"promptTokens": 4}));
    handle.end_row_elsewhere("k1", "aborted", NOW - 5000);
    agent_end(&mut audit, "completed");
    Ok(outcome(&handle, &audit, Value::Null))
}

fn observed_end_on_start_is_recorded() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", None);
    usage(&mut audit, json!({"promptTokens": 2}));
    agent_end(&mut audit, "error");
    audit.record_run_start(run("k2", &[])?, "agent", Some("completed"));
    Ok(outcome(&handle, &audit, Value::Null))
}

fn no_thread_session_records_nothing() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(None);
    let mut audit = audit_over(&handle);
    audit.record_run_start(run("k1", &[])?, "user", Some("completed"));
    agent_end(&mut audit, "completed");
    let listed = audit.list_session_open_runs()?;
    Ok(outcome(
        &handle,
        &audit,
        json!({"listed": runs_json(&listed)}),
    ))
}

fn runs_json(runs: &[Run]) -> Value {
    Value::Array(runs.iter().map(Run::to_json).collect())
}

/// The lost run: its owner stopped renewing it a minute ago.
fn lost_run() -> Result<Run, Box<dyn Error>> {
    run(
        "k-old",
        &[("ownerId", json!("gone")), ("heartbeatAt", json!(OLD))],
    )
}

fn takeover(handle: &Handle, lost_owner: &str) -> Result<(RunAudit, bool), Box<dyn Error>> {
    let mut audit = audit_over(handle);
    let lost = run(
        "k-old",
        &[("ownerId", json!(lost_owner)), ("heartbeatAt", json!(OLD))],
    )?;
    let took = audit.take_over(&[lost], "me", "k-old:resume:1");
    Ok((audit, took))
}

fn takeover_success() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.seed_row(lost_run()?, None);
    let (audit, took) = takeover(&handle, "gone")?;
    Ok(outcome(&handle, &audit, json!({"tookOver": took})))
}

fn takeover_audit_refused_keeps_lost_run_open() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.queue_audit(&[AuditAnswer::Accept(false)]);
    handle.seed_row(lost_run()?, None);
    let (audit, took) = takeover(&handle, "gone")?;
    Ok(outcome(&handle, &audit, json!({"tookOver": took})))
}

fn takeover_audit_throws_keeps_lost_run_held() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.queue_audit(&[AuditAnswer::Throw]);
    handle.seed_row(lost_run()?, None);
    let (audit, took) = takeover(&handle, "gone")?;
    Ok(outcome(&handle, &audit, json!({"tookOver": took})))
}

fn takeover_conflict_changes_nothing() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.seed_row(lost_run()?.with("ownerId", json!("other")), None);
    let (audit, took) = takeover(&handle, "gone")?;
    Ok(outcome(&handle, &audit, json!({"tookOver": took})))
}

fn legacy_setting_import_and_known() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let legacy = json!([
        run_value(
            "k-legacy-stale",
            &[("ownerId", json!("gone")), ("heartbeatAt", json!(OLD))]
        ),
        run_value(
            "k-legacy-live",
            &[
                ("ownerId", json!("other")),
                ("heartbeatAt", json!(NOW - 1000))
            ]
        ),
        run_value(
            "k-other-thread",
            &[
                ("threadId", json!("thread-2")),
                ("heartbeatAt", json!(NOW - 1000))
            ]
        ),
        run_value(
            "k-future",
            &[
                ("ownerId", json!("other")),
                ("heartbeatAt", json!(NOW + 60_000))
            ]
        ),
        run_value(
            "k-skew",
            &[
                ("ownerId", json!("other")),
                ("heartbeatAt", json!(NOW + 10_000))
            ]
        ),
    ]);
    handle.set_setting("thread-1", "factoryOpenRuns", legacy);
    let mut audit = audit_over(&handle);
    let listed = audit.list_session_open_runs()?;
    Ok(outcome(
        &handle,
        &audit,
        json!({"listed": runs_json(&listed)}),
    ))
}

fn legacy_fractional_heartbeat_is_kept() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    let legacy = json!([
        run_value(
            "k-frac-live",
            &[
                ("ownerId", json!("other")),
                ("heartbeatAt", json!(NOW as f64 - 1000.5))
            ]
        ),
        run_value(
            "k-frac-stale",
            &[
                ("ownerId", json!("gone")),
                ("heartbeatAt", json!(NOW as f64 - 30000.25))
            ]
        ),
        run_value(
            "k-frac-future",
            &[
                ("ownerId", json!("other")),
                ("heartbeatAt", json!(NOW as f64 + 10000.5))
            ]
        ),
        run_value(
            "k-frac-edge",
            &[
                ("ownerId", json!("other")),
                ("heartbeatAt", json!(NOW - 30000))
            ]
        ),
    ]);
    handle.set_setting("thread-1", "factoryOpenRuns", legacy);
    let mut audit = audit_over(&handle);
    let listed = audit.list_session_open_runs()?;
    Ok(outcome(
        &handle,
        &audit,
        json!({"listed": runs_json(&listed)}),
    ))
}

fn invalid_legacy_setting_is_ignored() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.set_setting("thread-1", "factoryOpenRuns", json!([{"kickoffId": "x"}]));
    let mut audit = audit_over(&handle);
    let listed = audit.list_session_open_runs()?;
    Ok(outcome(
        &handle,
        &audit,
        json!({"listed": runs_json(&listed)}),
    ))
}

fn heartbeat_store_error_is_swallowed() -> Result<Outcome, Box<dyn Error>> {
    let handle = Handle::new(Some("thread-1"));
    handle.seed_row(
        run(
            "k1",
            &[("ownerId", json!("me")), ("heartbeatAt", json!(NOW - 5000))],
        )?,
        None,
    );
    let mut audit = audit_over(&handle);
    audit.heartbeat("k1", "me", NOW);
    handle.fail_heartbeats();
    audit.heartbeat("k1", "me", NOW);
    Ok(outcome(&handle, &audit, json!({"second": "resolved"})))
}

fn run_scenario(name: &str) -> Result<Outcome, Box<dyn Error>> {
    match name {
        "completed_single_run" => completed_single_run(),
        "shared_turn_across_two_runs" => shared_turn_across_two_runs(),
        "refused_record_keeps_usage_for_retry" => refused_record_keeps_usage_for_retry(),
        "suspended_end_records_nothing" => suspended_end_records_nothing(),
        "already_ended_elsewhere_is_unreported" => already_ended_elsewhere_is_unreported(),
        "observed_end_on_start_is_recorded" => observed_end_on_start_is_recorded(),
        "no_thread_session_records_nothing" => no_thread_session_records_nothing(),
        "takeover_success" => takeover_success(),
        "takeover_audit_refused_keeps_lost_run_open" => {
            takeover_audit_refused_keeps_lost_run_open()
        }
        "takeover_audit_throws_keeps_lost_run_held" => takeover_audit_throws_keeps_lost_run_held(),
        "takeover_conflict_changes_nothing" => takeover_conflict_changes_nothing(),
        "legacy_setting_import_and_known" => legacy_setting_import_and_known(),
        "legacy_fractional_heartbeat_is_kept" => legacy_fractional_heartbeat_is_kept(),
        "invalid_legacy_setting_is_ignored" => invalid_legacy_setting_is_ignored(),
        "heartbeat_store_error_is_swallowed" => heartbeat_store_error_is_swallowed(),
        other => Err(format!("no replay for scenario {other}").into()),
    }
}

#[test]
fn replays_every_captured_scenario() -> TestResult {
    let records = load_fixture("run-ledger.jsonl")?;
    ensure_eq("scenario count", &records.len(), &15)?;
    for record in &records {
        let name = record["scenario"].as_str().ok_or("scenario name")?;
        let actual = run_scenario(name)?;
        ensure_eq(&format!("{name} calls"), &actual.calls, &record["calls"])?;
        ensure_eq(
            &format!("{name} results"),
            &actual.results,
            &record["results"],
        )?;
        let expected_warnings = record["warnings"].as_u64().ok_or("warnings count")?;
        ensure_eq(
            &format!("{name} warnings"),
            &(actual.warnings as u64),
            &expected_warnings,
        )?;
    }
    Ok(())
}
