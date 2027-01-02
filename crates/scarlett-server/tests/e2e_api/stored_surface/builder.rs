use serde_json::json;

use crate::e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_builder_lists_actions_details_and_runs() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();

    let catalog = stack.get(&who, "/api/agent-builder").await?;
    anyhow::ensure!(catalog.status == 200, "{}", catalog.text);
    anyhow::ensure!(catalog.json.is_object(), "{}", catalog.text);
    anyhow::ensure!(
        catalog.json["code-agent-input-processor"]["name"] == "code-agent-input-processor",
        "{}",
        catalog.text
    );
    anyhow::ensure!(
        catalog.json["code-agent-input-processor"]["origin"] == "code",
        "{}",
        catalog.text
    );

    let detail = stack.get(&who, "/api/agent-builder/workflow-builder").await?;
    anyhow::ensure!(detail.status == 200, "{}", detail.text);
    anyhow::ensure!(detail.json["name"] == "workflow-builder", "{}", detail.text);
    anyhow::ensure!(detail.json["origin"] == "code", "{}", detail.text);
    anyhow::ensure!(detail.json["stepGraph"].is_array(), "{}", detail.text);
    anyhow::ensure!(detail.json["steps"].is_object(), "{}", detail.text);
    anyhow::ensure!(detail.json["isProcessorWorkflow"] == false, "{}", detail.text);

    let invalid = stack.get(&who, "/api/agent-builder/surface-not-an-action").await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);
    anyhow::ensure!(
        invalid.json["error"]
            == "Invalid agent-builder action: surface-not-an-action. Valid actions are: merge-template, workflow-builder",
        "{}",
        invalid.text
    );

    let runs = stack.get(&who, "/api/agent-builder/workflow-builder/runs").await?;
    anyhow::ensure!(runs.status == 200, "{}", runs.text);
    anyhow::ensure!(runs.json["runs"].is_array(), "{}", runs.text);
    anyhow::ensure!(runs.json["total"] == 0, "{}", runs.text);

    let invalid_runs = stack.get(&who, "/api/agent-builder/surface-not-an-action/runs").await?;
    anyhow::ensure!(invalid_runs.status == 400, "{}", invalid_runs.text);
    anyhow::ensure!(
        invalid_runs.json["error"] == "Invalid agent-builder action: surface-not-an-action",
        "{}",
        invalid_runs.text
    );

    let anonymous_runs = stack.get(&Caller::Anonymous, "/api/agent-builder/merge-template/runs").await?;
    anyhow::ensure!(anonymous_runs.status == 401, "{}", anonymous_runs.text);
    anyhow::ensure!(anonymous_runs.json["error"] == "unauthorized", "{}", anonymous_runs.text);

    let missing_run = stack
        .get(&who, "/api/agent-builder/workflow-builder/runs/surface-no-run")
        .await?;
    anyhow::ensure!(missing_run.status == 404, "{}", missing_run.text);
    anyhow::ensure!(missing_run.json["error"] == "Workflow run not found", "{}", missing_run.text);

    let invalid_run = stack
        .get(&who, "/api/agent-builder/surface-not-an-action/runs/surface-no-run")
        .await?;
    anyhow::ensure!(invalid_run.status == 400, "{}", invalid_run.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn agent_builder_create_run_persists_a_readable_workflow_run() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();
    let created = stack
        .post(
            &who,
            "/api/agent-builder/workflow-builder/create-run?runId=surface-builder-run",
            &json!({"inputData": {"action": "create", "workflowName": "surface-created"}}),
        )
        .await?;
    anyhow::ensure!(created.status == 200, "{}", created.text);
    anyhow::ensure!(created.json["runId"] == "surface-builder-run", "{}", created.text);

    let runs = stack.get(&who, "/api/agent-builder/workflow-builder/runs").await?;
    anyhow::ensure!(runs.status == 200, "{}", runs.text);
    anyhow::ensure!(runs.json["total"] == 1, "{}", runs.text);
    anyhow::ensure!(
        runs.json["runs"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row["runId"] == "surface-builder-run")),
        "{}",
        runs.text
    );

    let read = stack
        .get(&who, "/api/agent-builder/workflow-builder/runs/surface-builder-run")
        .await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["runId"] == "surface-builder-run", "{}", read.text);
    anyhow::ensure!(read.json["workflowName"] == "workflow-builder", "{}", read.text);
    Ok(())
}
