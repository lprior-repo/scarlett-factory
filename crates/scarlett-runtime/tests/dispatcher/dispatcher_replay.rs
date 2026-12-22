#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

use scarlett_core::contracts::factory_dispatch_policy::is_run_bearing;
use serde_json::Value;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/dispatcher/fixtures/dispatcher_replay.yaml"
);
const RUN_CLAIM_LIMIT: i64 = 10;
const BOOKKEEPING_CLAIM_LIMIT: i64 = 4;

fn v<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn captured() -> Vec<Value> {
    fixture_yaml::read(FIXTURE).expect("dispatcher replay fixture must be valid YAML")
}

fn scenario<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| s(v(row, "scenario")) == name)
        .unwrap_or(&Value::Null)
}

fn committed(row: &Value) -> Vec<(String, String)> {
    let mut decisions = Vec::new();
    if let Some(committed) = v(row, "committed").as_array() {
        for decision in committed {
            decisions.push((
                s(v(decision, "type")).to_owned(),
                s(v(decision, "idempotencyKey")).to_owned(),
            ));
        }
    }
    decisions
}

fn claimed_at(row: &Value, limit: i64) -> Vec<String> {
    let mut claimed = Vec::new();
    if let Some(claims) = v(row, "claims").as_array() {
        for claim in claims {
            if v(claim, "limit").as_i64() == Some(limit)
                && let Some(keys) = v(claim, "claimed").as_array()
            {
                for key in keys {
                    if let Some(key) = key.as_str() {
                        claimed.push(key.to_owned());
                    }
                }
            }
        }
    }
    claimed
}

fn settlement<'a>(row: &'a Value, key: &str) -> &'a Value {
    if let Some(settlements) = v(row, "settlements").as_array() {
        for settle in settlements {
            if s(v(settle, "idempotencyKey")) == key {
                return settle;
            }
        }
    }
    &Value::Null
}

#[test]
fn the_capture_covers_the_three_dispatcher_scenarios() {
    let rows = captured();
    let mut names: Vec<&str> = rows.iter().map(|row| s(v(row, "scenario"))).collect();
    names.sort();
    assert_eq!(names, ["expired-lease", "lanes-one-each", "stale-binding"]);
}

#[test]
fn every_lane_class_commits_and_claims_its_decisions() {
    let rows = captured();
    let lanes = scenario(&rows, "lanes-one-each");
    let committed = committed(lanes);
    assert_eq!(committed.len(), 3);
    let mut run_bearing: Vec<&str> = committed
        .iter()
        .filter(|(ty, _)| is_run_bearing(ty))
        .map(|(_, key)| key.as_str())
        .collect();
    let mut bookkeeping: Vec<&str> = committed
        .iter()
        .filter(|(ty, _)| !is_run_bearing(ty))
        .map(|(_, key)| key.as_str())
        .collect();
    run_bearing.sort();
    bookkeeping.sort();
    assert_eq!(run_bearing, ["k-auto", "k-inter"]);
    assert_eq!(bookkeeping, ["k-book"]);
    let mut run_claimed = claimed_at(lanes, RUN_CLAIM_LIMIT);
    run_claimed.sort();
    assert_eq!(run_claimed, ["k-auto", "k-inter"]);
    assert_eq!(claimed_at(lanes, BOOKKEEPING_CLAIM_LIMIT), ["k-book"]);
}

#[test]
fn settlements_match_the_captured_execution_outcomes() {
    let rows = captured();
    let lanes = scenario(&rows, "lanes-one-each");
    let interactive = settlement(lanes, "k-inter");
    assert_eq!(s(v(interactive, "operation")), "completeDeferredDecision");
    assert_eq!(s(v(interactive, "status")), "succeeded");
    let automated = settlement(lanes, "k-auto");
    assert_eq!(s(v(automated, "operation")), "proposeDeferredDecision");
    assert_eq!(s(v(automated, "status")), "proposed");
    let bookkeeping = settlement(lanes, "k-book");
    assert_eq!(s(v(bookkeeping, "operation")), "failDeferredDecision");
    assert_eq!(s(v(bookkeeping, "status")), "retry");
    assert!(s(v(bookkeeping, "lastError")).contains("boardEngine.requestMove"));
}

#[test]
fn an_expired_lease_is_reclaimed_and_resettled() {
    let rows = captured();
    let expired = scenario(&rows, "expired-lease");
    assert_eq!(
        committed(expired),
        [("invokeSkill".to_owned(), "k-exp".to_owned())]
    );
    let mut run_claimed = claimed_at(expired, RUN_CLAIM_LIMIT);
    run_claimed.sort();
    assert!(run_claimed.contains(&"k-exp".to_owned()));
    let settle = settlement(expired, "k-exp");
    assert_eq!(s(v(settle, "operation")), "proposeDeferredDecision");
    assert_eq!(s(v(settle, "status")), "proposed");
}

#[test]
fn a_stale_pending_start_is_prepared_and_completed() {
    let rows = captured();
    let stale = scenario(&rows, "stale-binding");
    assert!(committed(stale).is_empty());
    assert_eq!(s(v(stale, "pendingStartKickoffKey")), "k-start");
    assert_eq!(s(v(stale, "pendingStartCompleted")), "sent");
}

#[test]
fn the_uncaptured_settle_surface_stays_a_recorded_gap() {
    let rows = captured();
    let lanes = scenario(&rows, "lanes-one-each");
    let automated = settlement(lanes, "k-auto");
    assert_ne!(s(v(automated, "status")), "succeeded");
    assert_eq!(s(v(automated, "operation")), "proposeDeferredDecision");
    let bookkeeping = settlement(lanes, "k-book");
    assert_eq!(s(v(bookkeeping, "status")), "retry");
}
