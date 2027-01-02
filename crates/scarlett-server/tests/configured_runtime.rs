mod e2e_support;

use e2e_support::{Caller, Stack};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn configured_binary_serves_authenticated_workflows_and_its_selected_dataset_store() -> anyhow::Result<()> {
    let assets = tempfile::tempdir()?;
    let page = "<!doctype html><title>Configured runtime</title><main>Selected deployment</main>";
    std::fs::write(assets.path().join("index.html"), page)?;
    let mut stack = Stack::start_with(vec![(
        "SCARLETT_UI_DIST".into(),
        assets.path().to_string_lossy().into_owned(),
    )]).await?;
    let project = stack.project("configured-runtime").await?;
    let token = stack.token(&[project]).await?;
    let caller = Caller::token(&token, project);
    let shell = stack.get(&Caller::local(), "/").await?;
    anyhow::ensure!(shell.status == 200 && shell.text == page, "configured UI was not served: {} {}", shell.status, shell.text);
    let workflows = stack.get(&caller, "/api/workflows").await?;
    anyhow::ensure!(workflows.status == 200 && workflows.json["code-agent-input-processor"]["steps"].is_object(), "registered workflow unavailable: {} {}", workflows.status, workflows.text);
    let created = stack.post(&caller, "/api/datasets", &json!({"name":"selected persistent store"})).await?;
    anyhow::ensure!(created.status == 200, "dataset create: {} {}", created.status, created.text);
    let id = created.json["id"].as_str().ok_or_else(|| anyhow::anyhow!("dataset id missing: {}", created.text))?;
    let path = format!("/api/datasets/{id}");
    stack.restart().await?;
    let persisted = stack.get(&caller, &path).await?;
    anyhow::ensure!(persisted.status == 200 && persisted.json["name"] == "selected persistent store", "dataset did not survive restart in selected store: {} {}", persisted.status, persisted.text);
    let isolated = Stack::start().await?;
    let other_project = isolated.project("other-runtime").await?;
    let absent = isolated.get(&Caller::project(other_project), &path).await?;
    anyhow::ensure!(absent.status == 404, "dataset leaked into another configured database: {} {}", absent.status, absent.text);
    let denied = stack.get(&Caller::Anonymous, "/api/workflows").await?;
    anyhow::ensure!(denied.status == 401, "anonymous workflow request was accepted: {}", denied.status);
    Ok(())
}
