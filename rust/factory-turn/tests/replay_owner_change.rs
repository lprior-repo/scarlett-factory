//! Replays `fixtures/owner_change_persist.json`, captured from the original
//! `POST /web/user-sessions/:sessionId/owner` route (`markOwnerChange`) with a
//! recording memory store. Each case that transfers ownership must produce the
//! same `saveMessages` call sequence. Message ids and timestamps are masked in
//! the capture (`<uuid>`, `<time>`); the replay supplies the same markers, so
//! those fields are compared as markers, not as generated values.
//!
//! Refusal cases (404, 409, 503) are not replayed: their checks sit in the
//! unported route handler.

use std::cell::RefCell;
use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::message_store::{Author, MessageStore, SignalThread, mark_owner_change};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/owner_change_persist.json");

/// Records every `save_messages` call as `{ "method", "args": { "messages" } }`,
/// the shape the capture records.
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

#[test]
fn replays_owner_change_save_sequence() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    let mut replayed = 0;
    for case in cases.iter().filter(|case| case["status"] == 200) {
        let name = case["name"].as_str().unwrap_or("<unnamed>");
        let store = RecordingStore::default();
        // The capture's transferred owner is `u2` ("Ada").
        let author = Author {
            id: "u2".to_owned(),
            name: Some("Ada".to_owned()),
        };
        mark_owner_change(
            &store,
            &threads_of(case)?,
            &author,
            || "<uuid>".to_owned(),
            "<time>",
        )?;
        let sent = store.calls.into_inner();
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
