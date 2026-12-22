use serde_json::{Value, json};

pub fn authorized_action() -> Value {
    json!({
        "type": "invokeSkill",
        "idempotencyKey": "a11:add:3+2",
        "role": "work",
        "skillName": "a11-add",
        "arguments": "{\"operation\":\"add\",\"left\":3,\"right\":2}"
    })
}

pub fn compute_authorized_action(action: &Value) -> Result<Value, String> {
    if action["type"] != "invokeSkill"
        || action["idempotencyKey"] != "a11:add:3+2"
        || action["role"] != "work"
        || action["skillName"] != "a11-add"
    {
        return Err("fixture action is not the authorized operation".to_owned());
    }
    let arguments: Value = serde_json::from_str(
        action["arguments"]
            .as_str()
            .ok_or_else(|| "authorized action arguments are missing".to_owned())?,
    )
    .map_err(|error| format!("invalid authorized action arguments: {error}"))?;
    if arguments["operation"] != "add" {
        return Err("fixture action requests an unsupported operation".to_owned());
    }
    let left = arguments["left"]
        .as_i64()
        .ok_or_else(|| "left operand is missing".to_owned())?;
    let right = arguments["right"]
        .as_i64()
        .ok_or_else(|| "right operand is missing".to_owned())?;
    left.checked_add(right)
        .map(|value| json!({"stdout": value.to_string(), "value": value}))
        .ok_or_else(|| "authorized action overflowed".to_owned())
}
