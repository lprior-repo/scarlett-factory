use serde_json::json;

use crate::e2e_support::{Caller, Stack};

const WORKSPACE: &str = "surface-unregistered-workspace";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn unregistered_workspace_reports_empty_or_missing_filesystem_consistently()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();
    let listed = stack.get(&who, "/api/workspaces").await?;
    anyhow::ensure!(listed.status == 200, "list: {} {}", listed.status, listed.text);
    anyhow::ensure!(
        listed.json["workspaces"].as_array().is_some_and(|rows| rows.iter().all(|row| row["id"] != WORKSPACE)),
        "unregistered workspace in list: {}",
        listed.text
    );
    let detail = stack.get(&who, "/api/workspaces/surface-unregistered-workspace").await?;
    anyhow::ensure!(
        detail.status == 200 && detail.json["isWorkspaceConfigured"] == false,
        "detail: {} {}",
        detail.status,
        detail.text
    );
    let read = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/fs/read?path=notes.txt")
        .await?;
    anyhow::ensure!(
        read.status == 404 && read.json["error"] == "No workspace filesystem configured",
        "fs read: {} {}",
        read.status,
        read.text
    );
    let missing_path = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/fs/read")
        .await?;
    anyhow::ensure!(missing_path.status == 400, "fs read without path: {} {}", missing_path.status, missing_path.text);
    let entries = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/fs/list?path=.")
        .await?;
    anyhow::ensure!(
        entries.status == 200
            && entries.json["entries"] == json!([])
            && entries.json["error"] == "No workspace filesystem configured",
        "fs list: {} {}",
        entries.status,
        entries.text
    );
    let stat = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/fs/stat?path=notes.txt")
        .await?;
    anyhow::ensure!(
        stat.status == 404 && stat.json["error"] == "No workspace filesystem configured",
        "fs stat: {} {}",
        stat.status,
        stat.text
    );
    let deleted = stack
        .call(&who, "DELETE", "/api/workspaces/surface-unregistered-workspace/fs/delete?path=notes.txt", None)
        .await?;
    anyhow::ensure!(
        deleted.status == 404 && deleted.json["error"] == "No workspace filesystem configured",
        "fs delete: {} {}",
        deleted.status,
        deleted.text
    );
    let search = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/search?query=needle")
        .await?;
    anyhow::ensure!(
        search.status == 200 && search.json["results"] == json!([]) && search.json["query"] == "needle",
        "search: {} {}",
        search.status,
        search.text
    );
    let no_query = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/search")
        .await?;
    anyhow::ensure!(
        no_query.status == 400 && no_query.json["issues"][0]["field"] == "query",
        "search without query: {} {}",
        no_query.status,
        no_query.text
    );
    let empty_query = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/search?query=")
        .await?;
    anyhow::ensure!(
        empty_query.status == 400 && empty_query.json["error"] == "Search query is required",
        "empty search: {} {}",
        empty_query.status,
        empty_query.text
    );
    let skills = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills")
        .await?;
    anyhow::ensure!(
        skills.status == 200 && skills.json["skills"] == json!([]) && skills.json["isSkillsConfigured"] == false,
        "skills: {} {}",
        skills.status,
        skills.text
    );
    let skill_search = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills/search?query=needle")
        .await?;
    anyhow::ensure!(
        skill_search.status == 200 && skill_search.json["results"] == json!([]) && skill_search.json["query"] == "needle",
        "skill search: {} {}",
        skill_search.status,
        skill_search.text
    );
    let skill = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills/no-skill")
        .await?;
    anyhow::ensure!(
        skill.status == 404 && skill.json["error"] == "No workspace with skills configured",
        "skill detail: {} {}",
        skill.status,
        skill.text
    );
    let references = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills/no-skill/references")
        .await?;
    anyhow::ensure!(references.status == 404, "references: {} {}", references.status, references.text);
    let reference = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills/no-skill/references/guide.md")
        .await?;
    anyhow::ensure!(
        reference.status == 404 && reference.json["error"] == "No workspace with skills configured",
        "reference: {} {}",
        reference.status,
        reference.text
    );
    let unsafe_reference = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills/no-skill/references/%2E%2E%2Fsecret")
        .await?;
    anyhow::ensure!(
        unsafe_reference.status == 400 && unsafe_reference.json["error"] == "Invalid reference path",
        "unsafe reference: {} {}",
        unsafe_reference.status,
        unsafe_reference.text
    );
    let short_search = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/search?q=x")
        .await?;
    anyhow::ensure!(
        short_search.status == 200 && short_search.json["skills"] == json!([]),
        "short registry search: {} {}",
        short_search.status,
        short_search.text
    );
    let no_registry_query = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/search")
        .await?;
    anyhow::ensure!(
        no_registry_query.status == 400 && no_registry_query.json["issues"][0]["field"] == "q",
        "registry search without q: {} {}",
        no_registry_query.status,
        no_registry_query.text
    );
    let bad_limit = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/popular?limit=0")
        .await?;
    anyhow::ensure!(
        bad_limit.status == 400 && bad_limit.json["issues"][0]["field"] == "limit",
        "popular limit: {} {}",
        bad_limit.status,
        bad_limit.text
    );
    let preview = stack
        .get(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/preview")
        .await?;
    anyhow::ensure!(
        preview.status == 400
            && preview.json["issues"].as_array().is_some_and(|issues| ["owner", "repo", "path"].iter().all(|field| issues.iter().any(|issue| issue["field"] == *field))),
        "preview without parameters: {} {}",
        preview.status,
        preview.text
    );
    let install = stack
        .post(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/install", &json!({}))
        .await?;
    anyhow::ensure!(
        install.status == 400
            && install.json["issues"].as_array().is_some_and(|issues| ["owner", "repo", "skillName"].iter().all(|field| issues.iter().any(|issue| issue["field"] == *field))),
        "install validation: {} {}",
        install.status,
        install.text
    );
    let remove = stack
        .post(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/remove", &json!({"skillName":"no-skill"}))
        .await?;
    anyhow::ensure!(remove.status == 404, "remove: {} {}", remove.status, remove.text);
    let update = stack
        .post(&who, "/api/workspaces/surface-unregistered-workspace/skills-sh/update", &json!({"skillName":"no-skill"}))
        .await?;
    anyhow::ensure!(update.status == 404, "update: {} {}", update.status, update.text);
    let denied = stack.get(&Caller::Anonymous, "/api/workspaces").await?;
    anyhow::ensure!(denied.status == 401, "anonymous list: {} {}", denied.status, denied.text);
    Ok(())
}
