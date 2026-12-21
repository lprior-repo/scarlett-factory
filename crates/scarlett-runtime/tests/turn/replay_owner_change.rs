use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::error::Error;

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::message_store::{
    Author, MessageStore, SignalThread, mark_owner_change,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/owner_change_persist.json");

#[derive(Default)]
struct RecordingStore {
    calls: RefCell<Vec<Value>>,
}

impl MessageStore for RecordingStore {
    fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError> {
        self.calls.borrow_mut().push(json!({
            "method": "saveMessages",
            "args": { "messages": messages },
        }));
        Ok(())
    }
}

fn threads_of(case: &Value) -> Result<Vec<SignalThread>, Box<dyn Error>> {
    let rows = case["input"]["threads"]
        .as_array()
        .ok_or("input.threads is not an array")?;
    rows.iter()
        .map(|row| {
            Ok(SignalThread {
                id: row["id"].as_str().ok_or("thread id")?.to_owned(),
                resource_id: row["resourceId"]
                    .as_str()
                    .ok_or("thread resourceId")?
                    .to_owned(),
            })
        })
        .collect()
}

/// The capture records each random message id as `<uuid>`. The store refuses a
/// repeated durable id, so the replay hands out distinct ids and folds them back
/// to the placeholder after checking they are distinct and each signal carries
/// its own message's id.
fn normalise_ids(name: &str, mut calls: Vec<Value>) -> Result<Vec<Value>, Box<dyn Error>> {
    let mut seen = HashSet::new();
    for call in &mut calls {
        let messages = call["args"]["messages"]
            .as_array_mut()
            .ok_or("saveMessages args.messages is not an array")?;
        for message in messages {
            let id = message["id"].as_str().ok_or("message id")?.to_owned();
            assert_eq!(
                message["content"]["metadata"]["signal"]["id"], id,
                "{name}: the signal must carry its message id"
            );
            assert!(
                seen.insert(id),
                "{name}: durable owner message ids must be distinct"
            );
            message["id"] = json!("<uuid>");
            message["content"]["metadata"]["signal"]["id"] = json!("<uuid>");
        }
    }
    Ok(calls)
}

#[test]
fn replays_owner_change_save_sequence() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    let mut replayed = 0;
    for case in cases.iter().filter(|case| case["status"] == 200) {
        let name = case["name"].as_str().unwrap_or("<unnamed>");
        let store = RecordingStore::default();
        let author = Author {
            id: "u2".to_owned(),
            name: Some("Ada".to_owned()),
        };
        let next = Cell::new(0_u32);
        mark_owner_change(
            &store,
            &threads_of(case)?,
            &author,
            || {
                next.set(next.get() + 1);
                format!("owner-signal-{}", next.get())
            },
            "<time>",
        )?;
        let sent = normalise_ids(name, store.calls.into_inner())?;
        assert_eq!(
            Value::Array(sent),
            case["saveMessages"],
            "{name}: saveMessages call sequence"
        );
        replayed += 1;
    }
    assert_eq!(
        replayed, 2,
        "expected the two transfer cases in the capture"
    );
    Ok(())
}
