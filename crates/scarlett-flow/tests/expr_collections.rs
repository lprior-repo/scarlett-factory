use scarlett_flow::expr::{evaluate, parse};
use serde_json::{json, Value};

fn eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

#[test]
fn sort_by_key_orders_items_and_keeps_equal_keys_stable() {
    let context = json!({
        "params": {
            "items": [
                {"id": "first", "rank": 2},
                {"id": "low", "rank": 1},
                {"id": "second", "rank": 2}
            ]
        }
    });

    assert_eq!(
        eval("sort_by_key(params.items, 'rank')", &context),
        Ok(json!([
            {"id": "low", "rank": 1},
            {"id": "first", "rank": 2},
            {"id": "second", "rank": 2}
        ]))
    );
}

#[test]
fn pluck_returns_field_values_and_null_for_missing_fields() {
    let context = json!({
        "params": {
            "items": [
                {"name": "alpha"},
                {"name": "beta", "label": "B"},
                {"label": "C"}
            ]
        }
    });

    assert_eq!(
        eval("pluck(params.items, 'name')", &context),
        Ok(json!(["alpha", "beta", null]))
    );
}

#[test]
fn get_reads_object_fields_and_list_indexes() {
    let context = json!({
        "params": {
            "object": {"present": "value"},
            "list": ["zero", "one"]
        }
    });

    assert_eq!(
        eval("get(params.object, 'present')", &context),
        Ok(json!("value"))
    );
    assert_eq!(
        eval("get(params.object, 'missing')", &context),
        Ok(Value::Null)
    );
    assert_eq!(eval("get(params.list, 1)", &context), Ok(json!("one")));
}

#[test]
fn null_missing_field_and_empty_list_keep_distinct_values() {
    let context = json!({"params": {"empty": []}});

    assert_eq!(eval("params.missing", &context), Ok(Value::Null));
    assert_eq!(eval("params.empty", &context), Ok(json!([])));
    assert_eq!(eval("len(params.missing)", &context), Ok(json!(0)));
    assert_eq!(eval("len(params.empty)", &context), Ok(json!(0)));
    assert_eq!(eval("!params.missing", &context), Ok(json!(true)));
    assert_eq!(eval("!params.empty", &context), Ok(json!(true)));
}

#[test]
fn short_circuit_skips_collection_errors() {
    let context = json!({});

    assert_eq!(eval("false && get([1], 9)", &context), Ok(json!(false)));
    assert_eq!(eval("true || pluck(1, 'name')", &context), Ok(json!(true)));
}

#[test]
fn sort_by_key_compound_mixed_values_is_exact_and_stable() {
    let context = json!({
        "params": {
            "items": [
                {"id": "array-late", "key": ["group", 9007199254740993u64], "payload": "a"},
                {"id": "object-first", "key": {"kind": "object", "value": 1}, "payload": "b"},
                {"id": "huge", "key": 9007199254740993u64, "payload": "c"},
                {"id": "null", "key": null, "payload": "d"},
                {"id": "missing", "payload": "e"},
                {"id": "object-second", "key": {"value": 1, "kind": "object"}, "payload": "f"},
                {"id": "array-early", "key": ["group", 9007199254740992u64], "payload": "g"},
                {"id": "huge-same", "key": 9007199254740993u64, "payload": "h"}
            ]
        }
    });

    assert_eq!(
        eval("sort_by_key(params.items, 'key')", &context),
        Ok(json!([
            {"id": "null", "key": null, "payload": "d"},
            {"id": "missing", "payload": "e"},
            {"id": "huge", "key": 9007199254740993u64, "payload": "c"},
            {"id": "huge-same", "key": 9007199254740993u64, "payload": "h"},
            {"id": "array-early", "key": ["group", 9007199254740992u64], "payload": "g"},
            {"id": "array-late", "key": ["group", 9007199254740993u64], "payload": "a"},
            {"id": "object-first", "key": {"kind": "object", "value": 1}, "payload": "b"},
            {"id": "object-second", "key": {"value": 1, "kind": "object"}, "payload": "f"}
        ]))
    );
}
