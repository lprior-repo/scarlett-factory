use super::*;
use std::{env, fs, path::PathBuf};
use tempfile::TempDir;

struct WorkspaceFixture {
    workspace: PathBuf,
    _temp: TempDir,
}

fn seeded_workspace() -> TestResult<WorkspaceFixture> {
    let home = env::var_os("HOME").ok_or("HOME is not set")?;
    let temp = tempfile::Builder::new()
        .prefix(".workspace-route-evidence-")
        .tempdir_in(home)?;
    let workspace = temp.path().join("workspace-evidence-project");
    fs::create_dir_all(workspace.join(".artifacts/nested"))?;
    fs::create_dir_all(workspace.join("src"))?;
    fs::write(
        workspace.join(".artifacts/nested/summary.txt"),
        "workspace artifact evidence\n",
    )?;
    fs::write(workspace.join("src/main.rs"), "fn main() {}\n")?;
    Ok(WorkspaceFixture {
        workspace: fs::canonicalize(workspace)?,
        _temp: temp,
    })
}

async fn get_json(
    router: &Router,
    route: &str,
    query: &[(&str, &str)],
) -> TestResult<(StatusCode, Value)> {
    let mut encoded = String::new();
    {
        let mut pairs = form_urlencoded::Serializer::new(&mut encoded);
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    let uri = format!("{route}?{encoded}");
    let (status, _, bytes) = raw(router, Method::GET, &uri, None).await?;
    let value = serde_json::from_slice(&bytes)?;
    Ok((status, value))
}

#[tokio::test]
async fn mounted_workspace_filesystem_routes_return_seeded_project_data() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let seeded = seeded_workspace()?;
    let workspace = seeded.workspace.to_string_lossy().into_owned();
    let artifact_path = ".artifacts/nested/summary.txt";
    let artifact_text = "workspace artifact evidence\n";

    let (status, listing) = get_json(&router, "/web/fs/list", &[("path", &workspace)]).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["path"], json!(workspace));
    let entries = listing["entries"]
        .as_array()
        .ok_or("filesystem entries missing")?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"], json!("src"));
    assert_eq!(
        entries[0]["path"],
        json!(seeded.workspace.join("src").to_string_lossy())
    );

    let (status, rendered) = get_json(
        &router,
        "/web/workspace/rendered/list",
        &[("workspacePath", &workspace), ("root", ".artifacts")],
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{rendered}");
    assert_eq!(rendered["workspacePath"], json!(workspace));
    assert_eq!(rendered["root"], json!(".artifacts"));
    let entries = rendered["entries"]
        .as_array()
        .ok_or("rendered entries missing")?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["name"], json!("nested"));
    assert_eq!(entries[0]["path"], json!("nested"));
    assert_eq!(entries[0]["type"], json!("directory"));
    assert_eq!(entries[1]["name"], json!("summary.txt"));
    assert_eq!(entries[1]["path"], json!("nested/summary.txt"));
    assert_eq!(entries[1]["type"], json!("file"));
    assert_eq!(entries[1]["size"], json!(artifact_text.len() as u64));

    let (status, artifacts) =
        get_json(&router, "/web/artifacts/list", &[("path", &workspace)]).await?;
    assert_eq!(status, StatusCode::OK, "{artifacts}");
    assert_eq!(artifacts["rootPath"], json!(workspace));
    assert_eq!(artifacts["artifactsPath"], rendered["rootPath"]);
    assert_eq!(artifacts["entries"], rendered["entries"]);

    let (status, file) = get_json(
        &router,
        "/web/workspace/file",
        &[("workspacePath", &workspace), ("path", artifact_path)],
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{file}");
    assert_eq!(file["workspacePath"], json!(workspace));
    assert_eq!(file["path"], json!(artifact_path));
    assert_eq!(file["name"], json!("summary.txt"));
    assert_eq!(file["size"], json!(artifact_text.len() as u64));
    assert_eq!(file["contentType"], json!("text"));
    assert_eq!(file["content"], json!(artifact_text));
    assert_eq!(file["truncated"], json!(false));

    let (status, codebase) =
        get_json(&router, "/web/codebase/resolve", &[("path", &workspace)]).await?;
    assert_eq!(status, StatusCode::OK, "{codebase}");
    assert_eq!(codebase["name"], json!("workspace-evidence-project"));
    assert_eq!(codebase["rootPath"], json!(workspace));
    assert!(codebase["resourceId"].as_str().is_some());
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_change_routes_validate_required_inputs() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let seeded = seeded_workspace()?;
    let workspace = seeded.workspace.to_string_lossy().into_owned();

    let (status, changes) = get_json(&router, "/web/workspace/changes", &[]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{changes}");
    assert_eq!(
        changes["error"],
        json!("Missing required query param: workspacePath")
    );

    let (status, patches) = get_json(
        &router,
        "/web/workspace/changes/patches",
        &[("workspacePath", &workspace), ("scope", "invalid")],
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{patches}");
    assert_eq!(
        patches["error"],
        json!("scope must be branch or uncommitted")
    );
    Ok(())
}
