use scarlett_runtime::workflow::replay;
use serde_json::{Value, json};

fn graph() -> Vec<Value> {
    vec![
        json!({
            "type": "mapping",
            "id": "capture-context",
            "mapConfig": "{\"value\":{\"requestContext\":\"tenant\"}}",
            "description": "capture request context",
            "metadata": {}
        }),
        json!({
            "type": "parallel",
            "steps": [
                {"type": "sleep", "id": "left-timer", "duration": 0},
                {"type": "sleep", "id": "right-timer", "duration": 0}
            ]
        }),
        json!({
            "type": "mapping",
            "id": "final-value",
            "mapConfig": "{\"value\":{\"requestContext\":\"tenant\"}}",
            "description": "retain recorded context value",
            "metadata": {}
        }),
    ]
}

fn admitted() -> Value {
    json!({
        "type": "admitted",
        "version": "scarlett-v1",
        "graph": graph(),
        "input": {"seed": 7},
        "requestContext": {"tenant": "cannot-recompute"}
    })
}

fn started(index: usize) -> Value {
    json!({"type": "started", "index": index})
}

fn completed(index: usize, output: Value) -> Value {
    json!({"type": "completed", "index": index, "output": output})
}

#[test]
fn recovery_advances_once_and_preserves_recorded_context_output() {
    let recorded = json!({"value": "request-context-result-9f31"});
    let prefix = vec![
        admitted(),
        started(0),
        completed(0, json!({"value": "mapped"})),
    ];
    let recovered = replay::inspect(&prefix).expect("acknowledged prefix replays");
    assert_eq!(recovered["status"], "ready");
    assert_eq!(recovered["completed"], 1);
    assert_eq!(recovered["nextIndex"], 1);

    let finished = vec![
        prefix[0].clone(),
        prefix[1].clone(),
        prefix[2].clone(),
        started(1),
        completed(1, json!({"left": "done", "right": "done"})),
        started(2),
        completed(2, recorded.clone()),
    ];
    let result = replay::inspect(&finished).expect("recovered run completes");
    assert_eq!(result["status"], "success");
    assert_eq!(result["completed"], 3);
    assert_eq!(result["result"], recorded);
}

#[test]
fn cancellation_is_terminal_at_ready_or_started_and_success_cannot_cancel() {
    let ready = vec![
        admitted(),
        started(0),
        completed(0, json!({"value": "mapped"})),
        json!({"type": "canceled"}),
    ];
    let ready_result = replay::inspect(&ready).expect("ready cancellation replays");
    assert_eq!(ready_result["status"], "canceled");
    assert_eq!(ready_result["nextIndex"], Value::Null);

    let started_run = vec![
        admitted(),
        started(0),
        completed(0, json!({"value": "mapped"})),
        started(1),
        json!({"type": "canceled"}),
    ];
    let started_result = replay::inspect(&started_run).expect("started cancellation replays");
    assert_eq!(started_result["status"], "canceled");
    assert_eq!(started_result["nextIndex"], Value::Null);

    let success = vec![
        admitted(),
        started(0),
        completed(0, json!("one")),
        started(1),
        completed(1, json!("two")),
        started(2),
        completed(2, json!("three")),
        json!({"type": "canceled"}),
    ];
    assert!(replay::inspect(&success).is_err());
}

#[test]
fn duplicate_or_corrupted_delivery_fails_closed() {
    let cases = [
        vec![
            admitted(),
            started(0),
            completed(0, json!("first")),
            completed(0, json!("duplicate")),
        ],
        vec![admitted(), started(0), started(0)],
        vec![admitted(), started(1)],
        vec![
            admitted(),
            started(0),
            completed(0, json!("first")),
            started(2),
        ],
        vec![admitted(), started(0), completed(1, json!("out-of-order"))],
        vec![
            admitted(),
            json!({"type": "completed", "index": 0, "output": null}),
        ],
    ];
    for records in cases {
        assert!(
            replay::inspect(&records).is_err(),
            "accepted corrupt journal: {records:?}"
        );
    }
}
