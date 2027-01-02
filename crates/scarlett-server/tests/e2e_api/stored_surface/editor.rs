use serde_json::json;

use crate::e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn editor_builder_reports_unconfigured_defaults() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();

    let settings = stack.get(&who, "/api/editor/builder/settings").await?;
    anyhow::ensure!(settings.status == 200, "{}", settings.text);
    anyhow::ensure!(settings.json["enabled"] == false, "{}", settings.text);
    anyhow::ensure!(settings.json["modelPolicy"]["active"] == false, "{}", settings.text);

    let workflow_settings = stack.get(&who, "/api/editor/workflow-builder/settings").await?;
    anyhow::ensure!(workflow_settings.status == 200, "{}", workflow_settings.text);
    anyhow::ensure!(workflow_settings.json == json!({"enabled": false}), "{}", workflow_settings.text);

    let models = stack.get(&who, "/api/editor/builder/models/available").await?;
    anyhow::ensure!(models.status == 200, "{}", models.text);
    anyhow::ensure!(models.json == json!({"providers": []}), "{}", models.text);

    let registries = stack.get(&who, "/api/editor/builder/registries").await?;
    anyhow::ensure!(registries.status == 200, "{}", registries.text);
    anyhow::ensure!(
        registries.json["registries"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == "skills-sh"
                && row["enabled"] == false
                && row["label"] == "skills.sh")),
        "{}",
        registries.text
    );

    let infrastructure = stack.get(&who, "/api/editor/builder/infrastructure").await?;
    anyhow::ensure!(infrastructure.status == 200, "{}", infrastructure.text);
    anyhow::ensure!(infrastructure.json.is_object(), "{}", infrastructure.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn editor_registries_validate_input_before_reporting_disabled() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();

    let search = stack
        .get(&who, "/api/editor/builder/registries/skills-sh/search?q=agent&limit=0")
        .await?;
    anyhow::ensure!(search.status == 400, "{}", search.text);
    anyhow::ensure!(search.json["error"] == "Invalid query parameters", "{}", search.text);
    anyhow::ensure!(search.json["issues"][0]["field"] == "limit", "{}", search.text);

    let popular = stack
        .get(&who, "/api/editor/builder/registries/skills-sh/popular?limit=0&offset=5")
        .await?;
    anyhow::ensure!(popular.status == 400, "{}", popular.text);
    anyhow::ensure!(popular.json["issues"][0]["field"] == "limit", "{}", popular.text);

    let preview = stack.get(&who, "/api/editor/builder/registries/skills-sh/preview").await?;
    anyhow::ensure!(preview.status == 400, "{}", preview.text);
    anyhow::ensure!(preview.json["error"] == "Invalid query parameters", "{}", preview.text);

    let install = stack
        .post(&who, "/api/editor/builder/registries/skills-sh/install", &json!({}))
        .await?;
    anyhow::ensure!(install.status == 400, "{}", install.text);
    anyhow::ensure!(install.json["error"] == "Invalid request body", "{}", install.text);

    let disabled_search = stack
        .get(&who, "/api/editor/builder/registries/skills-sh/search?q=agent&limit=5")
        .await?;
    anyhow::ensure!(disabled_search.status == 404, "{}", disabled_search.text);
    anyhow::ensure!(disabled_search.json["error"] == "Registry not found", "{}", disabled_search.text);

    let disabled_popular = stack
        .get(&who, "/api/editor/builder/registries/skills-sh/popular?limit=5&offset=0")
        .await?;
    anyhow::ensure!(disabled_popular.status == 404, "{}", disabled_popular.text);
    anyhow::ensure!(disabled_popular.json["error"] == "Registry not found", "{}", disabled_popular.text);

    let disabled_preview = stack
        .get(
            &who,
            "/api/editor/builder/registries/skills-sh/preview?owner=example&repo=skills&path=demo",
        )
        .await?;
    anyhow::ensure!(disabled_preview.status == 404, "{}", disabled_preview.text);
    anyhow::ensure!(disabled_preview.json["error"] == "Registry not found", "{}", disabled_preview.text);

    let disabled_install = stack
        .post(
            &who,
            "/api/editor/builder/registries/skills-sh/install",
            &json!({"owner": "example", "repo": "skills", "skillName": "demo"}),
        )
        .await?;
    anyhow::ensure!(disabled_install.status == 404, "{}", disabled_install.text);
    anyhow::ensure!(disabled_install.json["error"] == "Registry not found", "{}", disabled_install.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn editor_workflow_builder_stream_validates_then_reports_disabled() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();

    let invalid = stack.post(&who, "/api/editor/workflow-builder/stream", &json!({})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);

    let disabled = stack
        .post(
            &who,
            "/api/editor/workflow-builder/stream",
            &json!({"messages": [{"role": "user", "content": "Create a workflow"}], "model": "openai/gpt-4o-mini"}),
        )
        .await?;
    anyhow::ensure!(disabled.status == 404, "{}", disabled.text);
    anyhow::ensure!(
        disabled.json["error"] == "Workflow builder is not enabled",
        "{}",
        disabled.text
    );
    Ok(())
}
