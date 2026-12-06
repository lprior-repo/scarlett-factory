//! JSON-boundary parity for Mastra's pinned nested workflow state helpers.
//!
//! JavaScript values that are not JSON (including Dates, prototypes, cycles, and BigInt) are
//! intentionally outside this API. Rebase values are serde_json values, where object membership
//! distinguishes a missing key from a key whose value is null.

use serde_json::{Map, Value};

/// Applies nested-run changes since `base` to the parent's current `target` state.
///
/// The result contains final-state top-level keys only. For nested objects, concurrent parent
/// additions are retained and keys removed by the nested run are removed. Arrays are rebased only
/// when the nested run appended to an unchanged base prefix; all other array edits replace the
/// parent array. JSON object insertion also safely treats keys such as `__proto__` as data.
pub fn rebase_nested_state(target: &Value, base: &Value, final_state: &Value) -> Value {
    let Some(final_object) = final_state.as_object() else {
        return final_state.clone();
    };
    let Some(base_object) = base.as_object() else {
        return final_state.clone();
    };
    let target_object = target.as_object();
    Value::Object(
        final_object
            .iter()
            .map(|(key, final_value)| {
                let base_value = base_object.get(key);
                let target_value = target_object.and_then(|object| object.get(key));
                (
                    key.clone(),
                    rebase_value(target_value, base_value, final_value),
                )
            })
            .collect(),
    )
}

fn rebase_value(target: Option<&Value>, base: Option<&Value>, final_value: &Value) -> Value {
    let Some(target) = target else {
        return final_value.clone();
    };
    let Some(base) = base else {
        return final_value.clone();
    };
    if base == final_value {
        return target.clone();
    }
    if let (Some(target), Some(base), Some(final_values)) =
        (target.as_array(), base.as_array(), final_value.as_array())
        && final_values.len() >= base.len()
        && base
            .iter()
            .zip(final_values)
            .all(|(left, right)| left == right)
    {
        return Value::Array(
            target
                .iter()
                .cloned()
                .chain(final_values.iter().skip(base.len()).cloned())
                .collect(),
        );
    }
    match (
        target.as_object(),
        base.as_object(),
        final_value.as_object(),
    ) {
        (Some(target), Some(base), Some(final_object)) => {
            Value::Object(rebase_objects(target, base, final_object))
        }
        _ => final_value.clone(),
    }
}

fn rebase_objects(
    target: &Map<String, Value>,
    base: &Map<String, Value>,
    final_object: &Map<String, Value>,
) -> Map<String, Value> {
    let mut rebased = target
        .iter()
        .filter(|(key, _)| !base.contains_key(*key) || final_object.contains_key(*key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Map<_, _>>();
    rebased.extend(final_object.iter().map(|(key, final_value)| {
        (
            key.clone(),
            rebase_value(target.get(key), base.get(key), final_value),
        )
    }));
    rebased
}

/// Removes only the nested-run `startState` fields that the pinned Mastra helper strips.
///
/// Arrays passed as the step result are mapped one item deep. Within an item, only
/// `suspendPayload.__workflow_meta.startState` is removed and `foreachOutput` arrays are traversed
/// one item deep in the same way. All other values and metadata are retained. Non-JSON JavaScript
/// identity/prototype behavior is excluded at the serde_json boundary.
pub fn without_nested_run_start_state(step_result: &Value) -> Value {
    match step_result.as_array() {
        Some(items) => Value::Array(items.iter().map(strip_start_state_once).collect()),
        None => strip_start_state_once(step_result),
    }
}

fn strip_start_state_once(value: &Value) -> Value {
    let Some(result) = value.as_object() else {
        return value.clone();
    };
    let Some(suspend_payload) = result.get("suspendPayload").and_then(Value::as_object) else {
        return value.clone();
    };
    let Some(meta) = suspend_payload
        .get("__workflow_meta")
        .and_then(Value::as_object)
    else {
        return value.clone();
    };
    let has_base = meta.contains_key("startState");
    let foreach_output = meta.get("foreachOutput");
    let next_foreach = foreach_output
        .and_then(Value::as_array)
        .map(|items| items.iter().map(strip_start_state_once).collect::<Vec<_>>());
    let list_changed = next_foreach.as_ref().is_some_and(|items| {
        foreach_output
            .and_then(Value::as_array)
            .is_some_and(|original| items.iter().zip(original).any(|(next, old)| next != old))
    });
    if !has_base && !list_changed {
        return value.clone();
    }
    let mut next_meta = meta.clone();
    next_meta.remove("startState");
    if let Some(items) = next_foreach {
        next_meta.insert("foreachOutput".to_owned(), Value::Array(items));
    }
    let mut next_payload = suspend_payload.clone();
    next_payload.insert("__workflow_meta".to_owned(), Value::Object(next_meta));
    let mut next_result = result.clone();
    next_result.insert("suspendPayload".to_owned(), Value::Object(next_payload));
    Value::Object(next_result)
}
