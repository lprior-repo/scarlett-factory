mod background_tasks;
mod datasets;
mod knowledge;
mod logs;
mod memory;
mod observability;
mod vectors;

use serde_json::Value;

use crate::e2e_support::{Call, Caller, Stack};

pub(crate) fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

pub(crate) fn id(call: &Call, what: &str) -> anyhow::Result<String> {
    call.json["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("{what}: no id in {}", call.text))
}

pub(crate) fn contains<'a>(value: &'a Value, key: &str, id: &str) -> bool {
    value
        .get(key)
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("id").and_then(Value::as_str) == Some(id))
        })
}

pub(crate) async fn create_dataset(stack: &Stack, caller: &Caller, name: &str) -> anyhow::Result<String> {
    let call = stack
        .post(caller, "/api/datasets", &serde_json::json!({"name": name}))
        .await?;
    expect(&call, 200, "create dataset")?;
    id(&call, "create dataset")
}
