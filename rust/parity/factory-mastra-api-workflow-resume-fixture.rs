use serde_json::{Map, Value, json};

use super::{Call, Graph, Outcome, Plan};

pub const ID: &str = "local-resume-persistence-fixture";
const PREPARE: &str = "prepare";
pub const CHECKPOINT: &str = "checkpoint";
pub const DOWNSTREAM: &str = "double";

#[derive(Clone)]
pub struct Registration;

fn info() -> Value {
    json!({
        "name": ID,
        "origin": "code",
        "stepGraph": [
            {"type": "step", "step": {"id": PREPARE, "canSuspend": false}},
            {"type": "step", "step": {"id": CHECKPOINT, "canSuspend": true}},
            {"type": "step", "step": {"id": DOWNSTREAM, "canSuspend": false}}
        ]
    })
}

pub fn register(mut workflows: Value) -> Value {
    workflows[ID] = info();
    workflows
}

pub fn suspend(run_id: &str) -> Value {
    let info = info();
    let graph = Graph::resolve(ID, &info).unwrap();
    let input = json!({"seed": 12});
    let plan = Plan {
        index: 0,
        prior: None,
        payload: Some(input.clone()),
        context: Map::from_iter([("input".to_owned(), input)]),
        path: vec![],
        state: json!({"resumed": 0}),
        request_context: Map::from_iter([("boost".to_owned(), json!(2))]),
        per_step: false,
    };
    graph.execute(run_id, plan, None).snapshot(json!({}))
}

pub(super) fn validate_resume(data: Option<&Value>) -> Result<(), String> {
    if data
        .and_then(|value| value.get("amount"))
        .and_then(Value::as_i64)
        .is_some_and(|value| (0..=99).contains(&value))
    {
        Ok(())
    } else {
        Err("Invalid resume data: expected amount between 0 and 99".to_owned())
    }
}

pub(super) fn execute(id: &str, call: Call<'_>) -> Outcome {
    let Some(payload) = call.payload else {
        return failed("Missing step payload");
    };
    match id {
        PREPARE => match payload["seed"].as_i64().and_then(|seed| seed.checked_add(1)) {
            Some(base) => Outcome::Success(json!({"base": base})),
            None => failed("Invalid seed"),
        },
        CHECKPOINT => checkpoint(payload, call),
        DOWNSTREAM => match payload["subtotal"].as_i64() {
            Some(29) => failed("Downstream rejected subtotal 29"),
            Some(value) => match value.checked_mul(2) {
                Some(total) => Outcome::Success(json!({"total": total})),
                None => failed("Subtotal overflow"),
            },
            None => failed("Missing subtotal"),
        },
        _ => failed("Unknown fixture step"),
    }
}

fn checkpoint(payload: &Value, call: Call<'_>) -> Outcome {
    let Some(prior) = call.prior else {
        return Outcome::Suspended(json!({"bonus": 7}));
    };
    let Some((base, bonus, amount, boost)) = payload["base"]
        .as_i64()
        .zip(prior.record["suspendPayload"]["bonus"].as_i64())
        .zip(prior.resume_data.as_ref().and_then(|data| data["amount"].as_i64()))
        .zip(call.request_context.get("boost").and_then(Value::as_i64))
        .map(|(((base, bonus), amount), boost)| (base, bonus, amount, boost))
    else {
        return failed("Missing checkpoint data");
    };
    let Some(count) = call.state["resumed"]
        .as_u64()
        .and_then(|count| count.checked_add(1))
    else {
        return failed("Invalid checkpoint state");
    };
    call.state["resumed"] = json!(count);
    if amount == 0 {
        return match bonus.checked_add(1) {
            Some(bonus) => Outcome::Suspended(json!({"bonus": bonus})),
            None => failed("Checkpoint bonus overflow"),
        };
    }
    match [base, bonus, amount, boost].into_iter().try_fold(0_i64, i64::checked_add) {
        Some(subtotal) => Outcome::Success(json!({"subtotal": subtotal})),
        None => failed("Checkpoint subtotal overflow"),
    }
}

fn failed(message: &str) -> Outcome {
    Outcome::Failed(json!({"message": message}))
}
