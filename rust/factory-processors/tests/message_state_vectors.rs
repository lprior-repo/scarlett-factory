use factory_processors::message_list::state::MessageStateManager;
use factory_processors::message_list::types::MessageSource;
use serde_json::Value;

const VECTORS: &str = include_str!("fixtures/message-state-vectors.json");

fn vectors() -> Result<Value, String> {
    serde_json::from_str(VECTORS).map_err(|error| error.to_string())
}

#[derive(Clone, Copy)]
enum Op {
    Add(&'static str, &'static str),
    Remove(&'static str),
    ClearContext,
}

fn apply(state: &mut MessageStateManager, op: Op) -> Result<(), String> {
    match op {
        Op::Add(id, wire) => {
            let source = MessageSource::parse(wire).ok_or("unknown source")?;
            state.add_to_source(id, source)
        }
        Op::Remove(id) => {
            state.remove_message(id);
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
        ("memory m1", Op::Add("m1", "memory")),
        ("input m2", Op::Add("m2", "input")),
        ("response m3", Op::Add("m3", "response")),
        ("context m4", Op::Add("m4", "context")),
        ("user m5", Op::Add("m5", "user")),
        ("response m1 (moves from memory)", Op::Add("m1", "response")),
        ("response m2 (moves from input)", Op::Add("m2", "response")),
        ("removeMessage m3", Op::Remove("m3")),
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
    apply(&mut state, Op::Add("m1", "input"))?;
    apply(&mut state, Op::Add("m1", "response"))?;
    apply(&mut state, Op::Add("m2", "memory"))?;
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
    let threw = apply(&mut state, Op::Add("m1", "system")).is_err();
    assert_eq!(Value::from(threw), vectors["caseD"]["systemSourceThrows"]);
    Ok(())
}
