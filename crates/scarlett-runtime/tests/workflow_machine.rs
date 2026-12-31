use scarlett_runtime::workflow::{native, replay};
use serde_json::{Value, json};

fn sleep_graph(length: usize) -> Vec<Value> {
    (0..length)
        .map(|index| json!({"type":"sleep", "id":format!("step-{index}"), "duration":0}))
        .collect()
}

fn admitted(graph: &[Value]) -> Value {
    json!({"type":"admitted","version":"scarlett-v1","graph":graph,"input":{"seed":7}})
}

fn started(index: usize) -> Value {
    json!({"type":"started", "index":index})
}

fn completed(index: usize, output: Value) -> Value {
    json!({"type":"completed", "index":index, "output":output})
}

#[test]
fn vetted_graph_compiles_and_machine_advances_in_order() {
    let graph = sleep_graph(7);
    native::check(&graph).expect("vetted graph compiles");
    let mut machine = native::Machine::start(&graph).expect("machine starts");
    for index in 0..graph.len() {
        assert_eq!(machine.next().expect("next transition"), Some(index));
        machine
            .complete(index, Ok(&json!({"index":index})))
            .expect("completion transition");
    }
    assert_eq!(machine.next().expect("terminal transition"), None);
}

#[test]
fn replay_is_valid_at_each_interruption_boundary() {
    let graph = sleep_graph(4);
    for completed_count in 0..=graph.len() {
        let mut records = vec![admitted(&graph)];
        for index in 0..completed_count {
            records.push(started(index));
            records.push(completed(index, json!({"value":index, "source":"runtime"})));
        }
        let replayed = replay::inspect(&records).expect("prefix replays");
        assert_eq!(replayed["completed"], completed_count);
        if completed_count == graph.len() {
            assert_eq!(replayed["status"], "success");
            assert_eq!(replayed["nextIndex"], Value::Null);
        } else {
            assert_eq!(replayed["status"], "ready");
            assert_eq!(replayed["nextIndex"], completed_count);
            assert_eq!(replayed.get("result"), None);
        }
    }
}

#[test]
fn machine_rejects_wrong_next_and_duplicate_acknowledgement() {
    let graph = sleep_graph(2);
    let mut machine = native::Machine::start(&graph).expect("machine starts");
    assert_eq!(machine.next().expect("next transition"), Some(0));
    assert!(machine.complete(1, Ok(&Value::Null)).is_err());
    machine
        .complete(0, Ok(&Value::Null))
        .expect("first completion");
    assert!(machine.complete(0, Ok(&Value::Null)).is_err());
    assert_eq!(machine.next().expect("next transition"), Some(1));
}

#[test]
fn graph_length_limit_is_deterministic() {
    let accepted = sleep_graph(512);
    native::check(&accepted).expect("maximum graph length is admitted");
    let rejected = sleep_graph(513);
    assert!(native::check(&rejected).is_err());
    assert!(native::Machine::start(&rejected).is_err());
}

#[test]
fn parallel_group_is_one_atomic_top_level_transition() {
    let graph = vec![
        json!({
            "type":"parallel",
            "id":"fanout",
            "steps":[
                {"type":"sleep", "id":"left", "duration":0},
                {"type":"sleep", "id":"right", "duration":0}
            ]
        }),
        json!({"type":"sleep", "id":"after", "duration":0}),
    ];
    native::check(&graph).expect("parallel graph compiles");
    let mut machine = native::Machine::start(&graph).expect("machine starts");
    assert_eq!(machine.next().expect("parallel is ready"), Some(0));
    machine
        .complete(0, Ok(&Value::Null))
        .expect("parallel acknowledgement");
    assert_eq!(machine.next().expect("following entry is ready"), Some(1));
    machine
        .complete(1, Ok(&Value::Null))
        .expect("following acknowledgement");
    assert_eq!(machine.next().expect("success"), None);
}

#[test]
fn stored_operation_failures_and_cancels_cannot_dispatch_the_suffix() {
    let graph = sleep_graph(3);
    let prefix = vec![
        admitted(&graph),
        started(0),
        completed(0, json!({"value":1})),
        started(1),
    ];
    for (end, expected) in [
        (
            json!({"type":"failed","index":1,"error":{"message":"stopped"}}),
            "failed",
        ),
        (json!({"type":"canceled"}), "canceled"),
    ] {
        let mut log = prefix.clone();
        log.push(end);
        let (mut machine, summary) = replay::restore(&log).expect("stopped prefix");
        assert_eq!(summary["status"], expected);
        assert_eq!(machine.next().expect("terminal decision"), None);
        assert!(machine.complete(2, Ok(&Value::Null)).is_err());
        log.push(started(2));
        assert!(replay::inspect(&log).is_err());
    }
}

#[test]
fn unsupported_capabilities_are_rejected() {
    for graph in [
        vec![json!({"type":"agent", "id":"agent", "agentId":"a"})],
        vec![json!({"type":"tool", "id":"tool", "toolId":"t"})],
        vec![json!({"type":"foreach", "id":"foreach", "steps":[]})],
    ] {
        assert!(native::check(&graph).is_err());
        assert!(native::Machine::start(&graph).is_err());
    }
}

#[test]
fn inspect_reports_ready_in_flight_failed_and_successful_runs() {
    let graph = sleep_graph(2);
    let admitted = admitted(&graph);
    let ready = replay::inspect(&[admitted.clone()]).expect("ready replay");
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["nextIndex"], 0);

    let in_flight = replay::inspect(&[admitted.clone(), started(0)]).expect("in-flight replay");
    assert_eq!(in_flight["status"], "in_flight");
    assert_eq!(in_flight["nextIndex"], 0);

    let failed = replay::inspect(&[
        admitted.clone(),
        started(0),
        json!({"type":"failed", "index":0, "error":{"message":"boom", "source":"worker"}}),
    ])
    .expect("failed replay");
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"]["message"], "boom");
    assert_eq!(failed["error"]["source"], "worker");

    let successful = replay::inspect(&[
        admitted,
        started(0),
        completed(0, json!({"value":1, "source":"first"})),
        started(1),
        completed(1, json!({"value":2, "source":"second"})),
    ])
    .expect("successful replay");
    assert_eq!(successful["status"], "success");
    assert_eq!(successful["result"]["value"], 2);
    assert_eq!(successful["result"]["source"], "second");
}

#[test]
fn inspect_rejects_malformed_and_inconsistent_records() {
    let graph = sleep_graph(1);
    let cases = [
        vec![],
        vec![json!({"type":"started", "index":0})],
        vec![
            admitted(&graph),
            json!({"type":"completed", "index":0, "output":null}),
        ],
        vec![admitted(&graph), started(1)],
        vec![
            admitted(&graph),
            started(0),
            completed(0, json!(null)),
            completed(0, json!(null)),
        ],
        vec![admitted(&graph), json!({"type":"unknown"})],
        vec![
            admitted(&graph),
            started(0),
            json!({"type":"failed", "index":0, "error":{}}),
            started(0),
        ],
    ];
    for records in cases {
        assert!(
            replay::inspect(&records).is_err(),
            "malformed records accepted: {records:?}"
        );
    }
}
