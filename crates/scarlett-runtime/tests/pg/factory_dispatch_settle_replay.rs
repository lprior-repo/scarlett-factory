use std::collections::VecDeque;
use std::future::{Future, ready};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use scarlett_core::contracts::factory_dispatch_settle::{AttemptError, Settled};
use scarlett_runtime::pg::factory_dispatch_leases::{
    DecisionFailure, DeferredDecisionRow, LeaseIdentity,
};
use scarlett_runtime::pg::factory_dispatch_settle::{
    Admission, DecisionEffects, DecisionStore, DispatchAttempt, Outcome, WriteClock,
    dispatch_decision,
};
use serde_json::{Map, Value, json};
use tokio::sync::Notify;

const FIXTURE: &str = include_str!("fixtures/dispatch_decision_replay.json");
const OWNER: &str = "owner";

type Check<T> = Result<T, String>;

fn required<T>(value: Option<T>, what: &str) -> Check<T> {
    value.ok_or_else(|| format!("fixture is missing {what}"))
}

fn int(value: &Value, what: &str) -> Check<i64> {
    required(value.as_i64(), what)
}

fn text<'a>(value: &'a Value, what: &str) -> Check<&'a str> {
    required(value.as_str(), what)
}

#[derive(Default)]
struct Log(Mutex<Vec<Value>>);

impl Log {
    fn push(&self, entry: Value) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(entry);
    }

    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

enum Effect {
    Ok,
    Throw(String),
    Absent(String),
}

struct Knobs {
    effect: Effect,
    complete: bool,
    propose: bool,
    board_error: Option<String>,
}

impl Knobs {
    fn from(scenario: &Value) -> Check<Self> {
        let knobs = &scenario["knobs"];
        let message = |key: &str| knobs[key].as_str().map(str::to_owned);
        let effect = match text(&knobs["effect"], "effect knob")? {
            "ok" => Effect::Ok,
            "throw" => Effect::Throw(required(message("effectError"), "effectError")?),
            "absent" => Effect::Absent(required(message("absentError"), "absentError")?),
            other => return Err(format!("unknown effect knob {other}")),
        };
        Ok(Self {
            effect,
            complete: required(knobs["complete"].as_bool(), "complete knob")?,
            propose: required(knobs["propose"].as_bool(), "propose knob")?,
            board_error: message("boardError"),
        })
    }
}

fn row_from(scenario: &Value) -> Check<DeferredDecisionRow> {
    let row = &scenario["row"];
    let now = int(&scenario["cycleNowMs"], "cycleNowMs")?;
    let small = |key: &str| -> Check<i32> {
        i32::try_from(int(&row[key], key)?).map_err(|error| format!("{key}: {error}"))
    };
    Ok(DeferredDecisionRow {
        id: text(&row["id"], "row id")?.to_owned(),
        org_id: text(&row["orgId"], "row orgId")?.to_owned(),
        factory_project_id: text(&row["factoryProjectId"], "row factoryProjectId")?.to_owned(),
        evaluation_id: String::new(),
        work_item_id: row["workItemId"].as_str().map(str::to_owned),
        source_key: None,
        idempotency_key: text(&row["decision"]["idempotencyKey"], "idempotencyKey")?.to_owned(),
        causal_chain: Value::Null,
        actor: None,
        decision: row["decision"].clone(),
        status: "pending".to_owned(),
        attempts: small("attempts")?,
        claim_generation: 1,
        delivery_generation: small("deliveryGeneration")?,
        failure_occurrence: small("failureOccurrence")?,
        available_at_ms: now,
        lease_owner: Some(format!("owner:1:{}:1:token", small("deliveryGeneration")?)),
        lease_expires_at_ms: None,
        last_error: None,
        failure_code: None,
        approved_at_ms: required(row["approved"].as_bool(), "approved")?.then_some(0),
        approved_by: None,
        completed_at_ms: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    })
}

fn write_entry(
    identity: LeaseIdentity<'_>,
    method: &str,
    now_ms: i64,
    accepted: bool,
) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("method".to_owned(), json!(method));
    entry.insert("id".to_owned(), json!(identity.id));
    entry.insert("orgId".to_owned(), json!(identity.org_id));
    entry.insert(
        "factoryProjectId".to_owned(),
        json!(identity.factory_project_id),
    );
    entry.insert("ownerId".to_owned(), json!(identity.owner_id));
    entry.insert("nowMs".to_owned(), json!(now_ms));
    entry.insert("accepted".to_owned(), json!(accepted));
    entry
}

struct FakeStore<'a> {
    log: &'a Log,
    knobs: &'a Knobs,
    renewal: Option<(&'a Notify, Result<bool, &'static str>)>,
}

impl FakeStore<'_> {
    fn write(
        &self,
        identity: LeaseIdentity<'_>,
        method: &str,
        now_ms: i64,
        accepted: bool,
    ) -> Result<bool, &'static str> {
        self.log.push(Value::Object(write_entry(
            identity, method, now_ms, accepted,
        )));
        Ok(accepted)
    }
}

impl DecisionStore for FakeStore<'_> {
    type Error = &'static str;

    fn renew(
        &self,
        _: LeaseIdentity<'_>,
        _: i64,
        _: i64,
    ) -> impl Future<Output = Result<bool, &'static str>> + Send {
        ready(match self.renewal {
            Some((seen, outcome)) => {
                seen.notify_one();
                outcome
            }
            None => Ok(true),
        })
    }

    fn propose(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, &'static str>> + Send {
        ready(self.write(
            identity,
            "proposeDeferredDecision",
            now_ms,
            self.knobs.propose,
        ))
    }

    fn complete(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, &'static str>> + Send {
        ready(self.write(
            identity,
            "completeDeferredDecision",
            now_ms,
            self.knobs.complete,
        ))
    }

    fn supersede(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, &'static str>> + Send {
        ready(self.write(identity, "supersedeLeasedDecision", now_ms, true))
    }

    fn postpone(
        &self,
        identity: LeaseIdentity<'_>,
        available_at_ms: i64,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, &'static str>> + Send {
        let mut entry = write_entry(identity, "postponeDeferredDecision", now_ms, true);
        entry.insert("availableAtMs".to_owned(), json!(available_at_ms));
        self.log.push(Value::Object(entry));
        ready(Ok(true))
    }

    fn fail(
        &self,
        identity: LeaseIdentity<'_>,
        failure: DecisionFailure<'_>,
    ) -> impl Future<Output = Result<bool, &'static str>> + Send {
        let mut entry = write_entry(identity, "failDeferredDecision", failure.now_ms, true);
        entry.insert("availableAtMs".to_owned(), json!(failure.available_at_ms));
        entry.insert("lastError".to_owned(), json!(failure.last_error));
        entry.insert("failureCode".to_owned(), json!(failure.failure_code));
        entry.insert("terminal".to_owned(), json!(failure.terminal));
        entry.insert(
            "advanceDeliveryGeneration".to_owned(),
            json!(failure.advance_delivery_generation),
        );
        self.log.push(Value::Object(entry));
        ready(Ok(true))
    }
}

struct FakeEffects<'a> {
    log: &'a Log,
    knobs: &'a Knobs,
    after_renewal: Option<&'a Notify>,
}

impl DecisionEffects for FakeEffects<'_> {
    fn admit(
        &self,
        _: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<Admission, AttemptError>> + Send {
        ready(Ok(Admission::Execute))
    }

    fn prepare(
        &self,
        _: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        ready(match &self.knobs.board_error {
            Some(message) => Err(AttemptError::plain(message.clone())),
            None => Ok(()),
        })
    }

    fn execute(
        &self,
        row: &DeferredDecisionRow,
        _: i64,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        let result = match &self.knobs.effect {
            Effect::Absent(message) => Err(AttemptError::plain(message.clone())),
            effect => {
                let method = row.decision["type"].as_str().unwrap_or_default();
                self.log
                    .push(json!({ "method": method, "args": row.decision }));
                match effect {
                    Effect::Throw(message) => Err(AttemptError::plain(message.clone())),
                    _ => Ok(()),
                }
            }
        };
        async move {
            if let Some(after_renewal) = self.after_renewal {
                after_renewal.notified().await;
            }
            result
        }
    }
}

struct QueueClock(Mutex<VecDeque<i64>>);

impl WriteClock for QueueClock {
    fn now_ms(&self) -> i64 {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or(i64::MIN)
    }
}

async fn replay(scenario: &Value) -> Check<Vec<Value>> {
    let log = Log::default();
    let knobs = Knobs::from(scenario)?;
    let row = row_from(scenario)?;
    let store = FakeStore {
        log: &log,
        knobs: &knobs,
        renewal: None,
    };
    let effects = FakeEffects {
        log: &log,
        knobs: &knobs,
        after_renewal: None,
    };
    let now = int(&scenario["cycleNowMs"], "cycleNowMs")?;
    let clock = QueueClock(Mutex::new(
        required(scenario["clockMs"].as_array(), "clockMs")?
            .iter()
            .map(|value| int(value, "clockMs entry"))
            .collect::<Check<VecDeque<_>>>()?,
    ));
    let attempt = DispatchAttempt {
        owner_id: OWNER,
        cycle_now_ms: now,
        clock: &clock,
        lease_ms: int(&scenario["leaseMs"], "leaseMs")?,
    };
    for _ in 0..required(scenario["cycles"].as_u64(), "cycles")? {
        dispatch_decision(&store, &effects, &row, attempt)
            .await
            .map_err(|error| format!("settle write failed: {error:?}"))?;
    }
    // The original capture records logical owners. Check the full fence before
    // projecting each database call back to that public representation.
    let mut calls = log.take();
    for call in &mut calls {
        if let Some(owner) = call.get_mut("ownerId") {
            assert_eq!(owner.as_str(), row.lease_owner.as_deref());
            *owner = json!(OWNER);
        }
    }
    Ok(calls)
}

#[tokio::test]
async fn dispatch_decision_replays_js_capture() -> Check<()> {
    let scenarios: Vec<Value> = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    for scenario in &scenarios {
        let name = text(&scenario["name"], "name")?;
        let expected = required(scenario["expectedCalls"].as_array(), "expectedCalls")?;
        let actual = replay(scenario).await?;
        if actual != *expected {
            return Err(format!(
                "scenario {name}:\n  actual   {actual:?}\n  expected {expected:?}"
            ));
        }
    }
    Ok(())
}

#[tokio::test]
async fn renewal_failure_after_effect_defers_without_advancing_generation() -> Check<()> {
    let scenarios: Vec<Value> = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    let scenario = required(scenarios.first(), "scenario")?;
    let mut row = row_from(scenario)?;
    row.decision = json!({"type": "sendMessage"});
    row.approved_at_ms = Some(0);
    let now = int(&scenario["cycleNowMs"], "cycleNowMs")?;
    let knobs = Knobs {
        effect: Effect::Ok,
        complete: true,
        propose: true,
        board_error: None,
    };
    for renewal in [Ok(false), Err("storage unavailable")] {
        let log = Log::default();
        let renewed = Notify::new();
        let store = FakeStore {
            log: &log,
            knobs: &knobs,
            renewal: Some((&renewed, renewal)),
        };
        let effects = FakeEffects {
            log: &log,
            knobs: &knobs,
            after_renewal: Some(&renewed),
        };
        let attempt = DispatchAttempt {
            owner_id: OWNER,
            cycle_now_ms: now,
            clock: &|| now,
            lease_ms: 30,
        };
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            dispatch_decision(&store, &effects, &row, attempt),
        )
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            outcome,
            Outcome::Settled(Settled::Postponed {
                available_at_ms: now + 10_000
            })
        );
        let calls = log.take();
        let [effect, write] = calls.as_slice() else {
            return Err(format!("expected an effect and one settlement: {calls:?}"));
        };
        assert_eq!(effect["method"], "sendMessage");
        assert_eq!(write["method"], "postponeDeferredDecision");
    }
    Ok(())
}
