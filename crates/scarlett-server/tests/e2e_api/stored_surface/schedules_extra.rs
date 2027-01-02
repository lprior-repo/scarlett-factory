use serde_json::json;

use crate::journeys::{publish_agent, register_provider};
use crate::e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn schedules_read_back_changes_and_enforce_project_isolation()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    register_provider(&stack).await?;
    let mine = stack.project("schedule-surface-owner").await?;
    let other = stack.project("schedule-surface-other").await?;
    let owner = Caller::project(mine);
    let stranger = Caller::project(other);
    publish_agent(&stack, &owner, "surface-scheduled-agent", json!({})).await?;
    let created = stack
        .post(
            &owner,
            "/api/schedules",
            &json!({"id":"surface-schedule","agentId":"surface-scheduled-agent","prompt":"initial prompt","cron":"0 0 1 1 *","timezone":"UTC"}),
        )
        .await?;
    anyhow::ensure!(created.status == 200, "create: {} {}", created.status, created.text);
    anyhow::ensure!(
        created.json["id"] == "surface-schedule"
            && created.json["agentId"] == "surface-scheduled-agent"
            && created.json["prompt"] == "initial prompt"
            && created.json["cron"] == "0 0 1 1 *"
            && created.json["status"] == "active"
            && created.json["nextFireAt"].is_number(),
        "created schedule: {}",
        created.text
    );
    let read = stack.get(&owner, "/api/schedules/surface-schedule").await?;
    anyhow::ensure!(read.status == 200 && read.json["prompt"] == "initial prompt", "read: {} {}", read.status, read.text);
    let listed = stack.get(&owner, "/api/schedules").await?;
    anyhow::ensure!(
        listed.status == 200
            && listed.json["schedules"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-schedule" && row["prompt"] == "initial prompt")),
        "list: {} {}",
        listed.status,
        listed.text
    );
    let triggers = stack.get(&owner, "/api/schedules/surface-schedule/triggers").await?;
    anyhow::ensure!(triggers.status == 200 && triggers.json["triggers"].is_array(), "triggers: {} {}", triggers.status, triggers.text);
    let changed = stack
        .call(&owner, "PATCH", "/api/schedules/surface-schedule", Some(&json!({"prompt":"updated prompt","cron":"0 0 2 1 *"})))
        .await?;
    anyhow::ensure!(changed.status == 200, "patch: {} {}", changed.status, changed.text);
    let after = stack.get(&owner, "/api/schedules/surface-schedule").await?;
    anyhow::ensure!(
        after.status == 200 && after.json["prompt"] == "updated prompt" && after.json["cron"] == "0 0 2 1 *",
        "updated schedule: {} {}",
        after.status,
        after.text
    );
    anyhow::ensure!(after.json["nextFireAt"] != created.json["nextFireAt"], "cron update left nextFireAt unchanged: {}", after.text);
    let cross_read = stack.get(&stranger, "/api/schedules/surface-schedule").await?;
    anyhow::ensure!(cross_read.status == 404, "cross-project read: {} {}", cross_read.status, cross_read.text);
    let cross_list = stack.get(&stranger, "/api/schedules").await?;
    anyhow::ensure!(
        cross_list.status == 200
            && cross_list.json["schedules"].as_array().is_some_and(|rows| rows.iter().all(|row| row["id"] != "surface-schedule")),
        "cross-project list: {} {}",
        cross_list.status,
        cross_list.text
    );
    let cross_patch = stack
        .call(&stranger, "PATCH", "/api/schedules/surface-schedule", Some(&json!({"prompt":"stolen"})))
        .await?;
    anyhow::ensure!(cross_patch.status == 404, "cross-project patch: {} {}", cross_patch.status, cross_patch.text);
    let anonymous = stack.get(&Caller::Anonymous, "/api/schedules/surface-schedule").await?;
    anyhow::ensure!(anonymous.status == 401, "anonymous read: {} {}", anonymous.status, anonymous.text);
    let removed = stack.delete(&owner, "/api/schedules/surface-schedule").await?;
    anyhow::ensure!(removed.status == 200, "delete: {} {}", removed.status, removed.text);
    let gone = stack.get(&owner, "/api/schedules/surface-schedule").await?;
    anyhow::ensure!(gone.status == 404, "deleted schedule: {} {}", gone.status, gone.text);
    Ok(())
}
