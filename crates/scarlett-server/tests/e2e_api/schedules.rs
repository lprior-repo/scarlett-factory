use serde_json::json;

use crate::e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn schedules_create_update_pause_resume_and_delete_with_the_upstream_shape()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("sched-crud").await?;
    let who = Caller::token(&stack.token(&[project]).await?, project);
    let registered = stack
        .post(
            &Caller::local(),
            "/web/config/custom-providers",
            &json!({"name":"scripted","url":stack.provider().base(),"apiKey":"k","models":["scripted"]}),
        )
        .await?;
    anyhow::ensure!(registered.status == 200, "{}", registered.text);
    let agent = json!({"id":"sched-agent","name":"sched","instructions":"Answer.","model":{"provider":"scripted","name":"scripted"},"autoPublish":true});
    anyhow::ensure!(stack.post(&who, "/api/stored/agents", &agent).await?.status == 200);
    let mut failures = Vec::new();
    for bad in [
        json!({"agentId":"sched-agent"}),
        json!({"prompt":"x","cron":"0 0 1 1 *"}),
        json!({"agentId":"sched-agent","prompt":"x","cron":"not a cron"}),
        json!({"agentId":"sched-agent","workflowId":"w","prompt":"x","cron":"0 0 1 1 *"}),
    ] {
        let refused = stack.post(&who, "/api/schedules", &bad).await?;
        if !matches!(refused.status, 400 | 422) {
            failures.push(format!(
                "bad schedule {bad} answered {} {}",
                refused.status, refused.text
            ));
        }
    }
    let created = stack
        .post(
            &who,
            "/api/schedules",
            &json!({"id":"yearly","agentId":"sched-agent","prompt":"report","cron":"0 0 1 1 *","timezone":"UTC","name":"Yearly report","metadata":{"k":"v"}}),
        )
        .await?;
    anyhow::ensure!(
        created.status == 200,
        "create: {} {}",
        created.status,
        created.text
    );
    let id = created.json["id"].as_str().unwrap_or_default().to_owned();
    for (key, want) in [
        ("agentId", json!("sched-agent")),
        ("prompt", json!("report")),
        ("cron", json!("0 0 1 1 *")),
        ("timezone", json!("UTC")),
        ("name", json!("Yearly report")),
        ("metadata", json!({"k":"v"})),
        ("status", json!("active")),
    ] {
        if created.json[key] != want {
            failures.push(format!("created {key} is {} not {want}", created.json[key]));
        }
    }
    for key in ["nextFireAt", "createdAt", "updatedAt"] {
        if !created.json[key].is_number() {
            failures.push(format!("`{key}` is not a number: {}", created.text));
        }
    }
    let item = format!("/api/schedules/{id}");
    let listed = stack.get(&who, "/api/schedules").await?;
    if !listed.json["schedules"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
    {
        failures.push(format!("list lacks the schedule: {}", listed.text));
    }
    let changed = stack
        .call(
            &who,
            "PATCH",
            &item,
            Some(&json!({"prompt":"changed","cron":"0 0 2 1 *"})),
        )
        .await?;
    let read = stack.get(&who, &item).await?;
    if changed.status != 200 || read.json["prompt"] != "changed" || read.json["cron"] != "0 0 2 1 *"
    {
        failures.push(format!(
            "update: {} {} then {}",
            changed.status, changed.text, read.text
        ));
    }
    if read.json["nextFireAt"] == created.json["nextFireAt"] {
        failures.push("a new cron left nextFireAt unchanged".to_owned());
    }
    let paused = stack
        .post(&who, &format!("{item}/pause"), &json!({}))
        .await?;
    let after_pause = stack.get(&who, &item).await?;
    if paused.status != 200 || after_pause.json["status"] != "paused" {
        failures.push(format!(
            "pause: {} then {}",
            paused.status, after_pause.text
        ));
    }
    let resumed = stack
        .post(&who, &format!("{item}/resume"), &json!({}))
        .await?;
    let after_resume = stack.get(&who, &item).await?;
    if resumed.status != 200 || after_resume.json["status"] != "active" {
        failures.push(format!(
            "resume: {} then {}",
            resumed.status, after_resume.text
        ));
    }
    let triggers = stack.get(&who, &format!("{item}/triggers")).await?;
    if triggers.status != 200 || !triggers.json["triggers"].is_array() {
        failures.push(format!("triggers: {} {}", triggers.status, triggers.text));
    }
    let removed = stack.delete(&who, &item).await?;
    let gone = stack.get(&who, &item).await?;
    if removed.status != 200 || gone.status != 404 {
        failures.push(format!(
            "delete {} then read {}",
            removed.status, gone.status
        ));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
