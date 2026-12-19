use std::error::Error;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::task::{Context, Poll, Waker};

use scarlett_core::board_engine::update_fold::{
    FOLDABLE_UPDATE_STATUSES, FoldUpdateFailure, UpdateRecordView, event_route_ingress,
    fold_update, folds_with, update_group, update_superseded,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/update_fold.json");

#[test]
fn update_fold_matches_original_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    compare(
        "foldable statuses",
        serde_json::to_value(FOLDABLE_UPDATE_STATUSES)?,
        fixture
            .get("foldableStatuses")
            .cloned()
            .ok_or("foldableStatuses missing")?,
    )?;
    for row in rows(&fixture, "eventRouteIngress")? {
        let key = row
            .get("key")
            .and_then(Value::as_str)
            .ok_or("key must be a string")?;
        compare_row(
            row,
            json!(event_route_ingress(key)),
            row.get("expect")
                .cloned()
                .ok_or("ingress expectation missing")?,
        )?;
    }
    for row in rows(&fixture, "foldsWith")? {
        let stored = row.get("stored").ok_or("stored decision missing")?;
        let decision = row.get("decision").ok_or("decision missing")?;
        compare_row(
            row,
            json!(folds_with(stored, decision)?),
            row.get("expect")
                .cloned()
                .ok_or("foldsWith expectation missing")?,
        )?;
    }
    let group = fixture.get("updateGroup").ok_or("updateGroup missing")?;
    let records = group
        .get("records")
        .and_then(Value::as_array)
        .ok_or("updateGroup records must be an array")?;
    let decision = group
        .get("decision")
        .ok_or("updateGroup decision missing")?;
    compare(
        "updateGroup",
        serde_json::to_value(update_group(records, decision)?.iter().collect::<Vec<_>>())?,
        group
            .get("expect")
            .cloned()
            .ok_or("updateGroup expectation missing")?,
    )?;
    for row in rows(&fixture, "updateSuperseded")? {
        let group = row
            .get("group")
            .and_then(Value::as_array)
            .ok_or("group must be an array")?;
        let group: Vec<&Value> = group.iter().collect();
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .ok_or("id must be a string")?;
        compare_row(
            row,
            json!(update_superseded(group.as_slice(), id)?),
            row.get("expect")
                .cloned()
                .ok_or("superseded expectation missing")?,
        )?;
    }
    for row in rows(&fixture, "foldUpdate")? {
        compare_row(
            row,
            fold_capture(row)?,
            row.get("expect")
                .cloned()
                .ok_or("foldUpdate expectation missing")?,
        )?;
    }
    Ok(())
}

fn fold_capture(row: &Value) -> Result<Value, Box<dyn Error>> {
    let records = row
        .get("records")
        .and_then(Value::as_array)
        .ok_or("records must be an array")?;
    if row.get("viaUpdateGroup").and_then(Value::as_bool) == Some(true) {
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .ok_or("id must be a string")?;
        let own = records
            .iter()
            .find(|record| record.get("id").and_then(Value::as_str) == Some(id))
            .ok_or("own record missing")?;
        let decision = own.get("decision").ok_or("own decision missing")?;
        let group = update_group(records, decision)?;
        fold_capture_with_group(row, &group)
    } else {
        let group: Vec<&Value> = records.iter().collect();
        fold_capture_with_group(row, group.as_slice())
    }
}

fn fold_capture_with_group<G>(row: &Value, group: &G) -> Result<Value, Box<dyn Error>>
where
    G: UpdateRecordView + Sync + ?Sized,
{
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .ok_or("id must be a string")?;
    let committed = row
        .get("moveCommitted")
        .and_then(Value::as_object)
        .ok_or("moveCommitted must be an object")?;
    let pending_on = row
        .get("pendingOn")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let pending_case = pending_on.is_some();
    let gate = Arc::new(PendingGate::default());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let trace = Arc::new(Mutex::new(Vec::new()));
    let committed = Arc::new(committed.clone());
    let fail_on = row.get("failOn").and_then(Value::as_str).map(str::to_owned);
    let failure_message = row
        .get("failureMessage")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let callback_committed = Arc::clone(&committed);
    let callback_calls = Arc::clone(&calls);
    let callback_trace = Arc::clone(&trace);
    let callback_gate = Arc::clone(&gate);
    let folded_future = fold_update(group, id, move |other| {
        let other_id = other.get("id").and_then(Value::as_str).map(str::to_owned);
        let pending_on = pending_on.clone();
        let fail_on = fail_on.clone();
        let failure_message = failure_message.clone();
        let committed = Arc::clone(&callback_committed);
        let calls = Arc::clone(&callback_calls);
        let trace = Arc::clone(&callback_trace);
        let gate = Arc::clone(&callback_gate);
        async move {
            let Some(other_id) = other_id else {
                return Err("record id must be a string".to_owned());
            };
            push_entry(&calls, other_id.clone())?;
            if pending_case {
                push_entry(&trace, format!("start:{other_id}"))?;
            }
            if fail_on.as_deref() == Some(other_id.as_str()) {
                return Err(failure_message.unwrap_or_else(|| "failureMessage missing".to_owned()));
            }
            if pending_on.as_deref() == Some(other_id.as_str()) {
                push_entry(&trace, format!("pending:{other_id}"))?;
                GateFuture(gate).await;
                push_entry(&trace, format!("resume:{other_id}"))?;
            }
            if pending_case {
                push_entry(&trace, format!("done:{other_id}"))?;
            }
            Ok(committed
                .get(&other_id)
                .and_then(Value::as_bool)
                .is_some_and(|value| value))
        }
    });
    let mut folded_future = std::pin::pin!(folded_future);
    let mut context = Context::from_waker(Waker::noop());
    let first_poll = folded_future.as_mut().poll(&mut context);
    let (folded, pending) = match first_poll {
        Poll::Ready(result) if !pending_case => (result, None),
        Poll::Ready(_) => return Err("move callback resolved before being released".into()),
        Poll::Pending if pending_case => {
            let pending = (copy_entries(&calls)?, copy_entries(&trace)?);
            gate.release();
            let result = match folded_future.as_mut().poll(&mut context) {
                Poll::Ready(result) => result,
                Poll::Pending => return Err("released move callback remained pending".into()),
            };
            (result, Some(pending))
        }
        Poll::Pending => return Err("move callback unexpectedly remained pending".into()),
    };
    let calls = copy_entries(&calls)?;
    match folded {
        Ok(folded) => {
            let mut actual = Map::new();
            actual.insert("superseded".into(), json!(folded.superseded));
            actual.insert("since".into(), serde_json::to_value(folded.since)?);
            if let Some(event) = folded.event {
                actual.insert("event".into(), serde_json::to_value(event)?);
            }
            actual.insert("calls".into(), json!(calls));
            if let Some((pending_calls, pending_trace)) = pending {
                actual.insert("pendingCalls".into(), json!(pending_calls));
                actual.insert("pendingTrace".into(), json!(pending_trace));
                actual.insert("trace".into(), json!(copy_entries(&trace)?));
            }
            Ok(Value::Object(actual))
        }
        Err(FoldUpdateFailure::Update(error)) => {
            Ok(json!({ "error": error.to_string(), "calls": calls }))
        }
        Err(FoldUpdateFailure::MoveCommitted(error)) => {
            Ok(json!({ "error": error.to_string(), "calls": calls }))
        }
    }
}

#[derive(Default)]
struct PendingGate {
    ready: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl PendingGate {
    fn release(&self) {
        self.ready.store(true, Ordering::Release);
        if let Some(waker) = self.waker.lock().ok().and_then(|mut waker| waker.take()) {
            waker.wake();
        }
    }
}

struct GateFuture(Arc<PendingGate>);

impl Future for GateFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let gate = &self.get_mut().0;
        if gate.ready.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        match gate.waker.lock() {
            Ok(mut waker) => *waker = Some(context.waker().clone()),
            Err(_) => return Poll::Pending,
        }
        if gate.ready.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

fn push_entry(log: &Mutex<Vec<String>>, entry: String) -> Result<(), String> {
    log.lock()
        .map_err(|_| "captured callback log is poisoned".to_owned())?
        .push(entry);
    Ok(())
}

fn copy_entries(log: &Mutex<Vec<String>>) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(log
        .lock()
        .map_err(|_| "captured callback log is poisoned")?
        .clone())
}

fn rows<'a>(fixture: &'a Value, name: &str) -> Result<&'a [Value], Box<dyn Error>> {
    fixture
        .get(name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{name} must be an array").into())
}

fn compare_row(row: &Value, actual: Value, expected: Value) -> TestResult {
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .ok_or("case name missing")?;
    compare(name, actual, expected)
}

fn compare(name: &str, actual: Value, expected: Value) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{name}: got {actual}, expected {expected}").into())
    }
}
