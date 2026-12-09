#[path = "factory-controller-switch-thread-glm.rs"]
mod switch;
use serde_json::{Value, json};
use switch::{Refusal, Thread, Write};

const ORIGINAL: &str = include_str!("factory-controller-thread-switch-glm-original.json",);

fn original() -> Value {
    serde_json::from_str(ORIGINAL).expect("original baseline parses")
}

fn request(name: &str) -> (u16, Value) {
    original()["requests"]
        .as_array()
        .and_then(|rows| {
            rows.iter().find(|row| row["name"] == name).map(|row| {
                (
                    row["status"].as_u64().unwrap_or_default() as u16,
                    row["body"].clone(),
                )
            })
        })
        .expect("request captured")
}

fn stored(id: &str) -> Thread {
    let row = original()["threads"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .expect("thread captured")
        .clone();
    Thread {
        id: id.to_owned(),
        resource_id: row["resourceId"].as_str().unwrap_or_default().to_owned(),
        metadata: row["metadata"].as_object().cloned().unwrap_or_default(),
    }
}

#[test]
fn refusal_bodies_match_the_original() {
    let (status, body) = request("switch_missing_thread");
    let refusal = Refusal::ThreadNotFound("switch-glm-missing".to_owned());
    assert_eq!((refusal.status(), refusal.body()), (status, body));

    let (status, body) = request("switch_foreign_thread");
    let refusal = Refusal::ThreadNotFound("switch-glm-foreign".to_owned());
    assert_eq!((refusal.status(), refusal.body()), (status, body));

    let (status, body) = request("switch_absent_session");
    let refusal = Refusal::SessionNotStarted("switch-glm-absent".to_owned());
    assert_eq!((refusal.status(), refusal.body()), (status, body));

    let (status, body) = request("switch_unknown_controller");
    let refusal = Refusal::ControllerNotFound("unknown".to_owned());
    assert_eq!((refusal.status(), refusal.body()), (status, body));

    let (status, body) = request("switch_cold_session_foreign");
    assert_eq!(
        (
            Refusal::SessionNotFound.status(),
            Refusal::SessionNotFound.body()
        ),
        (status, body)
    );
}

#[test]
fn active_session_switches_to_owned_thread() {
    let stored = stored("switch-glm-stored");
    let (status, body) = request("switch_to_stored");
    let selection = switch::select(
        Some("switch-glm-live-first"),
        "switch-glm-stored",
        Some(&stored),
    );
    assert_eq!(selection.is_ok(), status == 200);
    assert_eq!(body, json!({"ok": true}));
    let selection = selection.expect("owned thread binds");
    assert_eq!(selection.previous.as_deref(), Some("switch-glm-live-first"));
    assert_eq!(selection.target.as_deref(), Some("switch-glm-stored"));
    assert!(!selection.cold);
}

#[test]
fn active_session_repeating_its_own_thread_is_a_no_op() {
    let stored = stored("switch-glm-stored");
    let (status, _) = request("switch_repeat_same");
    let selection = switch::select(
        Some("switch-glm-stored"),
        "switch-glm-stored",
        Some(&stored),
    );
    assert_eq!(selection.is_ok(), status == 200);
    assert_eq!(selection.expect("same thread").target, None);
}

#[test]
fn active_session_refuses_unknown_and_foreign_threads() {
    let foreign = stored("switch-glm-foreign");
    for (name, thread, resource) in [
        ("switch_missing_thread", None, "local"),
        ("switch_foreign_thread", Some(&foreign), "local"),
        (
            "switch_unreachable_thread",
            Some(&stored("switch-glm-unreachable")),
            "local",
        ),
    ] {
        let (status, _) = request(name);
        let owned = switch::owned(thread, resource);
        assert!(!owned, "{name}: must not bind");
        assert_eq!(status, Refusal::ThreadNotFound(String::new()).status());
    }
}

#[test]
fn cold_session_recovers_then_switches() {
    let (status, _) = request("switch_cold_session_thread");
    let bare = stored("switch-glm-bare");
    let selection = switch::select(None, "switch-glm-stored", Some(&bare)).expect("recoverable");
    assert!(selection.cold);
    assert_eq!(status, 200);
}

#[test]
fn non_target_rows_are_untouched_by_a_switch() {
    let original = original();
    let stored = original["threads"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == "switch-glm-stored"))
        .expect("stored row")
        .clone();
    let metadata = stored["metadata"]
        .as_object()
        .expect("metadata object")
        .clone();
    assert!(
        switch::writes(&metadata).is_empty(),
        "a thread that already carries thresholds and a clean model format is not rewritten"
    );
    assert_eq!(metadata.get("customTag"), Some(&json!("kept")));
    assert_eq!(metadata.get("thinkingLevel"), Some(&json!("high")));

    let foreign = original["threads"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == "switch-glm-foreign"))
        .expect("foreign row")
        .clone();
    let foreign = Thread {
        id: "switch-glm-foreign".to_owned(),
        resource_id: foreign["resourceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        metadata: foreign["metadata"].as_object().expect("metadata").clone(),
    };
    assert!(!switch::owned(Some(&foreign), "local"));
    assert_eq!(
        foreign.metadata.get("currentModelId"),
        Some(&json!("synthetic/foreign"))
    );
}

#[test]
fn hydration_backfills_only_missing_thresholds() {
    let bare = stored("switch-glm-bare");
    assert_eq!(bare.metadata, serde_json::Map::new());
    let hydrated = stored("switch-glm-events-a").metadata;
    let observation = hydrated
        .get("observationThreshold")
        .expect("original backfilled observation")
        .clone();
    let reflection = hydrated
        .get("reflectionThreshold")
        .expect("original backfilled reflection")
        .clone();
    assert_eq!(
        switch::writes(&bare.metadata),
        vec![
            Write::Set {
                key: "observationThreshold".to_owned(),
                value: observation
            },
            Write::Set {
                key: "reflectionThreshold".to_owned(),
                value: reflection
            },
        ]
    );
}

fn stream_events() -> Vec<Value> {
    original()["requests"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "stream_switch_full"))
        .and_then(|row| row["body"].as_array().cloned())
        .expect("stream captured")
}

#[test]
fn switch_to_a_fresh_thread_announces_only_the_binding() {
    let events: Vec<Value> = stream_events()
        .into_iter()
        .filter(|event| event.is_object())
        .collect();
    let binding = events
        .iter()
        .find(|event| event["type"] == "thread_changed")
        .expect("thread_changed captured");
    assert_eq!(binding["threadId"], "switch-glm-events-b");
    assert_eq!(binding["previousThreadId"], "switch-glm-events-a");

    let target = stored("switch-glm-events-b");
    let base = stream_events()
        .into_iter()
        .find(|event| event["type"] == "state_changed")
        .and_then(|event| event["state"].as_object().cloned())
        .expect("base state captured");
    let derived = switch::events(
        Some("switch-glm-events-a"),
        &target,
        &base,
        &serde_json::Map::new(),
        Some("openai/gpt-5.6-sol"),
        "build",
        &["build"],
    );
    assert_eq!(derived.thread_changed, *binding);
    assert_eq!(derived.state_changed, Vec::<Value>::new());
    assert_eq!(derived.model_changed, None);
    assert_eq!(derived.mode_changed, None);
}

#[test]
fn switch_to_a_thread_with_its_own_selection_hydrates_then_announces() {
    let events: Vec<Value> = stream_events()
        .into_iter()
        .filter(|event| event.is_object() && event["type"] != "follow_up_queued")
        .collect();
    let position = events
        .iter()
        .position(|event| event["type"] == "thread_changed")
        .expect("first binding announced");
    let captured: Vec<Value> = events[position + 1..].to_vec();
    let kinds: Vec<&str> = captured
        .iter()
        .map(|event| event["type"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        kinds,
        vec!["state_changed", "state_changed", "model_changed"]
    );

    let target = stored("switch-glm-events-a");
    let previous = stored("switch-glm-events-b");
    let base = stream_events()
        .into_iter()
        .find(|event| event["type"] == "state_changed")
        .and_then(|event| event["state"].as_object().cloned())
        .expect("base state captured");
    let derived = switch::events(
        Some("switch-glm-events-b"),
        &target,
        &base,
        &previous.metadata,
        Some("openai/gpt-5.6-sol"),
        "build",
        &["build"],
    );
    let mut produced: Vec<Value> = derived.state_changed.clone();
    if let Some(model) = &derived.model_changed {
        produced.push(model.clone());
    }
    assert_eq!(
        produced
            .iter()
            .map(|event| event["changedKeys"].clone())
            .collect::<Vec<_>>(),
        captured
            .iter()
            .map(|event| event["changedKeys"].clone())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        derived
            .model_changed
            .as_ref()
            .map(|event| event["modelId"].clone()),
        Some(captured[2]["modelId"].clone())
    );
}

#[test]
fn replayed_event_sequence_is_not_vacuous() {
    let events: Vec<Value> = stream_events()
        .into_iter()
        .filter(|event| event.is_object() && event["type"] != "follow_up_queued")
        .collect();
    let position = events
        .iter()
        .position(|event| event["type"] == "thread_changed")
        .expect("binding");
    let captured = &events[position + 1..];
    assert_eq!(captured.len(), 3);
    assert_eq!(
        captured[0]["changedKeys"],
        json!(["observationThreshold", "reflectionThreshold"])
    );
    assert_eq!(captured[1]["changedKeys"], json!(["thinkingLevel"]));
    assert_eq!(captured[2]["type"], "model_changed");
}
