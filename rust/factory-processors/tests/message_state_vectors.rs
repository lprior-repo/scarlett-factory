use factory_processors::message_list::state::{MessageStateManager, ObjectKey, TrackedMessage};
use factory_processors::message_list::types::MessageSource;
use serde_json::Value;

const VECTORS: &str = include_str!("fixtures/message-state-vectors.json");

fn vectors() -> Result<Value, String> {
    serde_json::from_str(VECTORS).map_err(|error| error.to_string())
}

/// `key` names the JS object; the dist keys its sets on that object, not on `id`.
#[derive(Clone, Copy)]
enum Op {
    Add(u64, &'static str, &'static str),
    Remove(u64, &'static str),
    ClearContext,
}

fn tracked(key: u64, id: &str) -> TrackedMessage {
    TrackedMessage {
        key: ObjectKey(key),
        id: id.to_owned(),
    }
}

fn apply(state: &mut MessageStateManager, op: Op) -> Result<(), String> {
    match op {
        Op::Add(key, id, wire) => {
            let source = MessageSource::parse(wire).ok_or("unknown source")?;
            state.add_to_source(&tracked(key, id), source)
        }
        Op::Remove(key, id) => {
            state.remove_message(&tracked(key, id));
            Ok(())
        }
        Op::ClearContext => {
            state.clear_context_messages();
            Ok(())
        }
    }
}

#[test]
fn source_tracking_matches_dist_after_each_step() -> Result<(), String> {
    let vectors = vectors()?;
    let ops = [
        ("memory m1", Op::Add(1, "m1", "memory")),
        ("input m2", Op::Add(2, "m2", "input")),
        ("response m3", Op::Add(3, "m3", "response")),
        ("context m4", Op::Add(4, "m4", "context")),
        ("user m5", Op::Add(5, "m5", "user")),
        (
            "response m1 (moves from memory)",
            Op::Add(1, "m1", "response"),
        ),
        (
            "response m2 (moves from input)",
            Op::Add(2, "m2", "response"),
        ),
        ("removeMessage m3", Op::Remove(3, "m3")),
        ("clearContextMessages", Op::ClearContext),
    ];
    let steps = vectors["caseA"]["steps"].as_array().ok_or("steps")?;
    assert_eq!(steps.len(), ops.len());
    let mut state = MessageStateManager::default();
    for (step, (label, op)) in steps.iter().zip(ops) {
        apply(&mut state, op)?;
        assert_eq!(step["label"], label);
        assert_eq!(
            Value::Object(state.serialize_source_tracking()),
            step["tracking"],
            "after {label}"
        );
    }
    let checker = state.source_checker();
    for pair in vectors["caseA"]["finalGetSource"]
        .as_array()
        .ok_or("finalGetSource")?
    {
        let id = pair[0].as_str().ok_or("id")?;
        assert_eq!(
            checker.source_of(id).map(MessageSource::wire),
            pair[1].as_str(),
            "source of {id}"
        );
    }
    Ok(())
}

#[test]
fn is_new_message_and_tracking_match_dist() -> Result<(), String> {
    let vectors = vectors()?;
    let case = &vectors["caseC"];
    let mut state = MessageStateManager::default();
    apply(&mut state, Op::Add(1, "m1", "input"))?;
    apply(&mut state, Op::Add(1, "m1", "response"))?;
    apply(&mut state, Op::Add(2, "m2", "memory"))?;
    assert_eq!(
        Value::from(state.is_new_message("m1")),
        case["newMessageM1"]
    );
    assert_eq!(
        Value::from(state.is_new_message("m2")),
        case["newMessageM2"]
    );
    assert_eq!(
        Value::from(state.is_new_message("zz")),
        case["newMessageUnknown"]
    );
    assert_eq!(
        Value::Object(state.serialize_source_tracking()),
        case["tracking"]
    );
    Ok(())
}

#[test]
fn system_source_throws_like_dist() -> Result<(), String> {
    let vectors = vectors()?;
    let mut state = MessageStateManager::default();
    let error = apply(&mut state, Op::Add(1, "m1", "system"));
    assert_eq!(
        Value::from(error.is_err()),
        vectors["caseD"]["systemSourceThrows"]
    );
    assert_eq!(
        error.err().as_deref(),
        vectors["caseD"]["systemErrorText"].as_str()
    );
    Ok(())
}

#[test]
fn distinct_objects_with_one_id_are_tracked_separately_like_dist() -> Result<(), String> {
    let vectors = vectors()?;
    let case = &vectors["caseE"];

    let mut state = MessageStateManager::default();
    apply(&mut state, Op::Add(1, "m1", "input"))?;
    apply(&mut state, Op::Add(2, "m1", "input"))?;
    assert_eq!(
        Value::Object(state.serialize_source_tracking()),
        case["dupInput"]
    );
    apply(&mut state, Op::Remove(2, "m1"))?;
    assert_eq!(
        Value::Object(state.serialize_source_tracking()),
        case["dupInputAfterRemoveB"]
    );

    let mut state = MessageStateManager::default();
    apply(&mut state, Op::Add(1, "m1", "input"))?;
    apply(&mut state, Op::Add(1, "m1", "input"))?;
    assert_eq!(
        Value::Object(state.serialize_source_tracking()),
        case["sameObjTwice"]
    );

    let mut state = MessageStateManager::default();
    apply(&mut state, Op::Add(1, "m1", "input"))?;
    apply(&mut state, Op::Add(2, "m1", "response"))?;
    assert_eq!(
        Value::Object(state.serialize_source_tracking()),
        case["responseOtherObj"]
    );
    Ok(())
}

#[test]
fn deserialize_source_tracking_matches_dist_case_b() -> Result<(), String> {
    let vectors = vectors()?;
    let case_b = &vectors["caseB"];
    let serialized = case_b["serialized"].as_object().ok_or("serialized")?;
    let mut messages = Vec::new();
    for (index, message) in serialized["messages"]
        .as_array()
        .ok_or("messages")?
        .iter()
        .enumerate()
    {
        let id = message["id"].as_str().ok_or("message id")?;
        messages.push(tracked(index as u64, id));
    }
    let mut state = MessageStateManager::default();
    state.deserialize_source_tracking(serialized, &messages)?;
    assert_eq!(
        Value::Object(state.serialize_source_tracking()),
        case_b["restoredTracking"],
    );
    assert_eq!(
        state
            .source_checker()
            .source_of("m1")
            .map(MessageSource::wire),
        case_b["restoredChecker"].as_str(),
    );
    Ok(())
}
