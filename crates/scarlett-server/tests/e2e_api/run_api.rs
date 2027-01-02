use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

fn timestamped(value: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .filter(|key| {
            !value[**key]
                .as_str()
                .is_some_and(|text| text.len() >= 20 && text.contains('T'))
        })
        .map(|key| format!("`{key}` is not a date-time in {value}"))
        .collect()
}

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    Ok(Caller::token(&stack.token(&[project]).await?, project))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn variables_round_trip_per_project_with_the_upstream_shape() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = member(&stack, "vars-a").await?;
    let b = member(&stack, "vars-b").await?;
    let mut failures = Vec::new();
    for bad in [
        json!({"name":"1bad","value":"x"}),
        json!({"name":"GOOD"}),
        json!({"name":"has space","value":"x"}),
    ] {
        let refused = stack.post(&a, "/api/v1/variables", &bad).await?;
        if refused.status != 400 {
            failures.push(format!("bad variable {bad} answered {}", refused.status));
        }
    }
    let created = stack
        .post(
            &a,
            "/api/v1/variables",
            &json!({"name":"GREETING","value":"hello"}),
        )
        .await?;
    if created.status != 200 {
        anyhow::bail!("create variable: {} {}", created.status, created.text);
    }
    if created.json["name"] != "GREETING" || created.json["value"] != "hello" {
        failures.push(format!("create echoed {}", created.text));
    }
    failures.extend(timestamped(&created.json, &["created_at", "updated_at"]));
    let listed = stack.get(&a, "/api/v1/variables").await?;
    if !listed.json["data"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["name"] == "GREETING" && row["value"] == "hello")
    }) {
        failures.push(format!("list lacks the variable: {}", listed.text));
    }
    let changed = stack
        .put(
            &a,
            "/api/v1/variables/GREETING",
            &json!({"value":"goodbye"}),
        )
        .await?;
    if changed.status != 200 || changed.json["value"] != "goodbye" {
        failures.push(format!(
            "update answered {} {}",
            changed.status, changed.text
        ));
    }
    let seen = stack.get(&b, "/api/v1/variables").await?;
    if seen.text.contains("GREETING") {
        failures.push(format!("another project lists the variable: {}", seen.text));
    }
    let foreign = stack
        .put(&b, "/api/v1/variables/GREETING", &json!({"value":"hijack"}))
        .await?;
    let absent = stack
        .put(&b, "/api/v1/variables/NO_SUCH", &json!({"value":"x"}))
        .await?;
    if foreign.status != 404 || absent.status != 404 {
        failures.push(format!(
            "another project's update: {} vs missing {}",
            foreign.status, absent.status
        ));
    }
    let foreign_delete = stack.delete(&b, "/api/v1/variables/GREETING").await?;
    if foreign_delete.status != 404 {
        failures.push(format!(
            "another project's delete answered {}",
            foreign_delete.status
        ));
    }
    let kept = stack.get(&a, "/api/v1/variables").await?;
    if !kept.text.contains("goodbye") {
        failures.push(format!(
            "the variable changed after the other project's attempts: {}",
            kept.text
        ));
    }
    let removed = stack.delete(&a, "/api/v1/variables/GREETING").await?;
    if !matches!(removed.status, 200 | 204) {
        failures.push(format!("delete answered {}", removed.status));
    }
    let gone = stack.get(&a, "/api/v1/variables").await?;
    if gone.text.contains("GREETING") {
        failures.push(format!("the variable survived its delete: {}", gone.text));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn secrets_are_stored_listed_without_their_value_and_deleted() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let a = member(&stack, "secrets-a").await?;
    let b = member(&stack, "secrets-b").await?;
    let secret = "s3cr3t-value-that-must-not-come-back";
    let mut failures = Vec::new();
    for bad in [
        json!({"name":"API_TOKEN","value":secret}),
        json!({"name":"API_TOKEN","value":secret,"type":"nonsense"}),
    ] {
        let refused = stack.post(&a, "/api/v1/secrets", &bad).await?;
        if refused.status != 400 {
            failures.push(format!(
                "bad secret {} answered {}",
                refused.text, refused.status
            ));
        }
    }
    let created = stack
        .post(
            &a,
            "/api/v1/secrets",
            &json!({"name":"API_TOKEN","value":secret,"type":"token"}),
        )
        .await?;
    if created.status != 200 {
        anyhow::bail!("create secret: {} {}", created.status, created.text);
    }
    failures.extend(timestamped(&created.json, &["created_at", "updated_at"]));
    if created.text.contains(secret) {
        failures.push("create echoed the secret value".to_owned());
    }
    let listed = stack.get(&a, "/api/v1/secrets").await?;
    if listed.text.contains(secret)
        || !listed.json["data"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["name"] == "API_TOKEN" && row["type"] == "token")
        })
    {
        failures.push(format!("list: {}", listed.text));
    }
    if stack
        .get(&b, "/api/v1/secrets")
        .await?
        .text
        .contains("API_TOKEN")
    {
        failures.push("another project lists the secret".to_owned());
    }
    let foreign = stack
        .call(
            &b,
            "DELETE",
            "/api/v1/secrets",
            Some(&json!({"name":"API_TOKEN"})),
        )
        .await?;
    if foreign.status != 404 {
        failures.push(format!(
            "another project's delete answered {}",
            foreign.status
        ));
    }
    let removed = stack
        .call(
            &a,
            "DELETE",
            "/api/v1/secrets",
            Some(&json!({"name":"API_TOKEN"})),
        )
        .await?;
    if !matches!(removed.status, 200 | 204) {
        failures.push(format!(
            "delete answered {} {}",
            removed.status, removed.text
        ));
    }
    if stack
        .get(&a, "/api/v1/secrets")
        .await?
        .text
        .contains("API_TOKEN")
    {
        failures.push("the secret survived its delete".to_owned());
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
