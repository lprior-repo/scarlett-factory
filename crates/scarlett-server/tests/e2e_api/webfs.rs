use std::os::unix::fs::symlink;
use std::path::Path;

use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

fn expect(call: &crate::e2e_support::Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn entry<'a>(call: &'a crate::e2e_support::Call, path: &str) -> Option<&'a Value> {
    call.json["entries"]
        .as_array()?
        .iter()
        .find(|entry| entry["path"].as_str() == Some(path) || entry["name"].as_str() == Some(path))
}

fn write(path: &Path, content: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().expect("file has a parent")).expect("create parent");
    std::fs::write(path, content).expect("write file");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn web_filesystem_routes_read_real_files_confined_to_home() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();
    let home = stack.home().canonicalize()?;
    let project = home.join("webfs/project");
    write(
        &project.join(".artifacts/report.txt"),
        "rendered report\n",
    );
    write(&project.join(".artifacts/nested/data.txt"), "nested data\n");
    write(&project.join(".artifacts/binary.bin"), [0xff, 0xfe, 0x01]);
    write(&project.join("notes.txt"), "not rendered\n");
    write(&project.join(".artifacts/big.txt"), vec![b'a'; 524_289]);
    std::fs::create_dir_all(home.join("webfs/otherdir"))?;
    let outside = tempfile::tempdir()?;
    symlink(outside.path(), home.join("webfs/escape"))?;
    let git_project = home.join("webfs/gitproj");
    std::fs::create_dir_all(&git_project)?;
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&git_project)
        .status()?;
    anyhow::ensure!(init.success(), "git init failed");
    let commit = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=e2e",
            "-c",
            "user.email=e2e@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ])
        .current_dir(&git_project)
        .status()?;
    anyhow::ensure!(commit.success(), "git commit failed");

    let listing = stack.get(&local, "/web/fs/list").await?;
    expect(&listing, 200, "fs list root")?;
    anyhow::ensure!(
        listing.json["root"].as_str() == Some(home.to_string_lossy().as_ref()),
        "fs root: {}",
        listing.text
    );
    anyhow::ensure!(
        listing.json["parent"].is_null(),
        "root listing has a parent: {}",
        listing.text
    );
    anyhow::ensure!(
        entry(&listing, "webfs").is_some_and(|entry| entry["name"] == "webfs"),
        "fs root does not list webfs: {}",
        listing.text
    );

    let listing = stack.get(&local, "/web/fs/list?path=webfs").await?;
    expect(&listing, 200, "fs list subdirectory")?;
    anyhow::ensure!(
        listing.json["path"].as_str() == Some(home.join("webfs").to_string_lossy().as_ref()),
        "fs subdirectory path: {}",
        listing.text
    );
    for present in ["project", "otherdir", "gitproj"] {
        anyhow::ensure!(
            entry(&listing, present).is_some(),
            "fs listing is missing {present}: {}",
            listing.text
        );
    }
    for hidden in ["escape", "notes.txt"] {
        anyhow::ensure!(
            entry(&listing, hidden).is_none(),
            "fs listing exposes {hidden}: {}",
            listing.text
        );
    }

    let clamped = stack.get(&local, "/web/fs/list?path=../outside").await?;
    expect(&clamped, 200, "fs list out-of-root path clamps")?;
    anyhow::ensure!(
        clamped.json["path"].as_str() == Some(home.to_string_lossy().as_ref()),
        "out-of-root path did not clamp to root: {}",
        clamped.text
    );

    let missing = stack.get(&local, "/web/artifacts/list").await?;
    expect(&missing, 400, "artifacts list without path")?;
    anyhow::ensure!(
        missing.json["error"] == "Missing required query param: path",
        "artifacts list error: {}",
        missing.text
    );

    let artifacts = stack
        .get(&local, "/web/artifacts/list?path=webfs/project")
        .await?;
    expect(&artifacts, 200, "artifacts list")?;
    anyhow::ensure!(
        artifacts.json["rootPath"].as_str() == Some(project.to_string_lossy().as_ref()),
        "artifacts workspace: {}",
        artifacts.text
    );
    anyhow::ensure!(
        artifacts.json["artifactsPath"]
            .as_str()
            .is_some_and(|path| path.ends_with(".artifacts")),
        "artifacts path: {}",
        artifacts.text
    );
    let report = entry(&artifacts, "report.txt")
        .ok_or_else(|| anyhow::anyhow!("artifacts missing report.txt: {}", artifacts.text))?;
    anyhow::ensure!(
        report["type"] == "file" && report["size"] == 16,
        "report entry: {report}"
    );
    let nested = entry(&artifacts, "nested/data.txt")
        .ok_or_else(|| anyhow::anyhow!("artifacts missing nested/data.txt: {}", artifacts.text))?;
    anyhow::ensure!(nested["type"] == "file", "nested entry: {nested}");
    anyhow::ensure!(
        entry(&artifacts, "nested").is_some_and(|entry| entry["type"] == "directory"),
        "artifacts missing nested directory: {}",
        artifacts.text
    );
    anyhow::ensure!(
        entry(&artifacts, "../notes.txt").is_none()
            && !artifacts.text.contains("notes.txt"),
        "artifacts escaped the rendered root: {}",
        artifacts.text
    );

    let rendered = stack
        .get(
            &local,
            "/web/workspace/rendered/list?workspacePath=webfs/project&root=.artifacts",
        )
        .await?;
    expect(&rendered, 200, "rendered list")?;
    anyhow::ensure!(
        rendered.json["root"] == ".artifacts"
            && rendered.json["entries"] == artifacts.json["entries"],
        "rendered list differs from artifacts list: {} vs {}",
        rendered.text,
        artifacts.text
    );

    let bad_root = stack
        .get(
            &local,
            "/web/workspace/rendered/list?workspacePath=webfs/project&root=src",
        )
        .await?;
    expect(&bad_root, 403, "rendered list with unapproved root")?;
    anyhow::ensure!(
        bad_root.json["error"] == "Root is not approved for rendered workspace access",
        "rendered list error: {}",
        bad_root.text
    );

    let no_root = stack
        .get(&local, "/web/workspace/rendered/list?workspacePath=webfs/project")
        .await?;
    expect(&no_root, 400, "rendered list without root")?;

    let file = stack
        .get(
            &local,
            "/web/workspace/file?workspacePath=webfs/project&path=.artifacts/report.txt",
        )
        .await?;
    expect(&file, 200, "workspace file read")?;
    anyhow::ensure!(
        file.json["content"] == "rendered report\n"
            && file.json["contentType"] == "text"
            && file.json["name"] == "report.txt"
            && file.json["path"] == ".artifacts/report.txt"
            && file.json["size"] == 16
            && file.json["truncated"] == false,
        "workspace file body: {}",
        file.text
    );

    let big = stack
        .get(
            &local,
            "/web/workspace/file?workspacePath=webfs/project&path=.artifacts/big.txt",
        )
        .await?;
    expect(&big, 200, "workspace file truncation")?;
    anyhow::ensure!(
        big.json["truncated"] == true
            && big.json["size"] == 524_289
            && big.json["content"].as_str().is_some_and(|content| content.len() == 524_288),
        "workspace file truncation flags: {}",
        big.text.chars().take(200).collect::<String>()
    );

    let binary = stack
        .get(
            &local,
            "/web/workspace/file?workspacePath=webfs/project&path=.artifacts/binary.bin",
        )
        .await?;
    expect(&binary, 200, "workspace binary file")?;
    anyhow::ensure!(
        binary.json["contentType"] == "unsupported" && binary.json.get("content").is_none(),
        "workspace binary body: {}",
        binary.text
    );

    let wrong_root = stack
        .get(
            &local,
            "/web/workspace/file?workspacePath=webfs/project&path=notes.txt",
        )
        .await?;
    expect(&wrong_root, 403, "workspace file outside rendered root")?;

    let directory = stack
        .get(
            &local,
            "/web/workspace/file?workspacePath=webfs/project&path=.artifacts",
        )
        .await?;
    expect(&directory, 400, "workspace file is a directory")?;
    anyhow::ensure!(
        directory.json["error"] == "Path is a directory",
        "directory error: {}",
        directory.text
    );

    let traversal = stack
        .get(
            &local,
            "/web/workspace/file?workspacePath=webfs/project&path=.artifacts/../notes.txt",
        )
        .await?;
    expect(&traversal, 403, "workspace file traversal")?;

    let escape = stack
        .get(
            &local,
            "/web/workspace/rendered/list?workspacePath=webfs/escape&root=.artifacts",
        )
        .await?;
    expect(&escape, 403, "rendered list through an escaping symlink")?;

    let changes = stack
        .get(&local, "/web/workspace/changes?workspacePath=webfs/project")
        .await?;
    expect(&changes, 200, "workspace changes")?;
    anyhow::ensure!(
        changes.json["available"] == false && changes.json["changes"] == json!([]),
        "workspace changes body: {}",
        changes.text
    );

    let no_workspace = stack.get(&local, "/web/workspace/changes").await?;
    expect(&no_workspace, 400, "workspace changes without workspace")?;

    let patches = stack
        .get(
            &local,
            "/web/workspace/changes/patches?workspacePath=webfs/project&scope=uncommitted",
        )
        .await?;
    expect(&patches, 200, "workspace patches")?;
    anyhow::ensure!(
        patches.json["available"] == false
            && patches.json["scope"] == "uncommitted"
            && patches.json["patches"] == json!({})
            && patches.json["omittedPatches"] == json!({}),
        "workspace patches body: {}",
        patches.text
    );

    let bad_scope = stack
        .get(
            &local,
            "/web/workspace/changes/patches?workspacePath=webfs/project&scope=bogus",
        )
        .await?;
    expect(&bad_scope, 400, "workspace patches invalid scope")?;
    anyhow::ensure!(
        bad_scope.json["error"] == "scope must be branch or uncommitted",
        "scope error: {}",
        bad_scope.text
    );

    for route in [
        "/web/workspace/tree?workspacePath=webfs/project",
        "/web/workspace/files?workspacePath=webfs/project",
    ] {
        let unavailable = stack.get(&local, route).await?;
        expect(&unavailable, 403, "session workspace unavailable")?;
        anyhow::ensure!(
            unavailable.json["error"] == "Session workspace is not available",
            "{route}: {}",
            unavailable.text
        );
    }

    let codebase = stack
        .get(&local, "/web/codebase/resolve?path=webfs/project")
        .await?;
    expect(&codebase, 200, "codebase resolve")?;
    anyhow::ensure!(
        codebase.json["name"] == "project"
            && codebase.json["rootPath"].as_str() == Some(project.to_string_lossy().as_ref())
            && codebase.json["resourceId"].as_str().is_some_and(|id| !id.is_empty()),
        "codebase body: {}",
        codebase.text
    );

    let git_codebase = stack
        .get(&local, "/web/codebase/resolve?path=webfs/gitproj")
        .await?;
    expect(&git_codebase, 200, "codebase resolve git repository")?;
    anyhow::ensure!(
        git_codebase.json["name"] == "gitproj"
            && git_codebase.json["gitBranch"].is_string()
            && git_codebase.json["rootPath"].as_str()
                == Some(git_project.to_string_lossy().as_ref()),
        "git codebase body: {}",
        git_codebase.text
    );

    let outside_root = stack
        .get(&local, "/web/codebase/resolve?path=/etc")
        .await?;
    expect(&outside_root, 403, "codebase resolve outside root")?;
    anyhow::ensure!(
        outside_root.json["error"] == "Path is outside the browsable root",
        "codebase error: {}",
        outside_root.text
    );

    let no_path = stack.get(&local, "/web/codebase/resolve").await?;
    expect(&no_path, 400, "codebase resolve without path")?;

    for caller in [&Caller::Anonymous, &Caller::Bare] {
        let denied = stack.get(caller, "/web/fs/list").await?;
        expect(&denied, 401, "fs list without a local caller")?;
        let denied = stack
            .get(caller, "/web/codebase/resolve?path=webfs/project")
            .await?;
        expect(&denied, 401, "codebase resolve without a local caller")?;
    }
    Ok(())
}
