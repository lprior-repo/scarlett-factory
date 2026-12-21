use super::*;

fn change<'a>(changes: &'a [Value], path: &str) -> Option<&'a Value> {
    changes
        .iter()
        .find(|entry| entry.get("path").and_then(Value::as_str) == Some(path))
}

#[tokio::test]
async fn mounted_workspace_web_files_changes_and_rendered_routes() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();
    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );

    let checkout = native.checkout();
    git(&checkout, &["update-ref", "refs/remotes/origin/main", &pin])?;
    git(&checkout, &["config", "user.name", "Fixture"])?;
    git(&checkout, &["config", "user.email", "fixture@localhost"])?;
    fs::write(checkout.join("proof/text.txt"), "committed update\n")?;
    fs::write(checkout.join("proof/committed.txt"), "committed file\n")?;
    git(&checkout, &["add", "proof"])?;
    git(&checkout, &["commit", "-m", "Committed workspace changes"])?;
    fs::write(checkout.join("proof/bytes.bin"), [0_u8, 255, 66, 128])?;
    fs::write(checkout.join("proof/dirty.txt"), "uncommitted file\n")?;
    fs::create_dir_all(checkout.join(".artifacts/reports"))?;
    fs::write(
        checkout.join(".artifacts/reports/summary.md"),
        "rendered result\n",
    )?;

    fs::create_dir_all(checkout.join(".git/info"))?;
    fs::write(
        checkout.join(".git/info/exclude"),
        ".artifacts/\nproof/ignored.txt\n",
    )?;
    fs::write(checkout.join("proof/ignored.txt"), "private")?;
    for path in ["proof%2Fignored.txt", "..%2Fother", ".git%2Fconfig"] {
        assert_eq!(
            request(
                &router,
                Method::GET,
                &format!("/web/workspace/file?workspacePath={PUBLIC}&path={path}"),
                None
            )
            .await?
            .0,
            StatusCode::FORBIDDEN
        );
    }
    let (status, tree) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/tree?workspacePath={PUBLIC}&path=proof"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tree["workspacePath"], PUBLIC);
    assert_eq!(tree["path"], "proof");
    assert_eq!(tree["available"], true);
    let entries = tree["entries"].as_array().ok_or("tree entries missing")?;
    for (name, entry_type) in [
        ("bytes.bin", "file"),
        ("committed.txt", "file"),
        ("dirty.txt", "file"),
        ("text.txt", "file"),
    ] {
        assert!(
            entries.iter().any(|entry| entry["name"] == name
                && entry["path"] == format!("proof/{name}")
                && entry["type"] == entry_type),
            "tree omitted {name}: {entries:?}"
        );
    }
    assert!(
        entries
            .iter()
            .all(|entry| entry["name"] != ".git" && entry["name"] != "ignored.txt")
    );

    let (status, index) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/files?workspacePath={PUBLIC}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(index["workspacePath"], PUBLIC);
    assert_eq!(index["available"], true);
    let paths = index["paths"]
        .as_array()
        .ok_or("file index paths missing")?;
    for path in [
        "proof/bytes.bin",
        "proof/committed.txt",
        "proof/dirty.txt",
        "proof/text.txt",
    ] {
        assert!(
            paths.iter().any(|value| value.as_str() == Some(path)),
            "file index omitted {path}: {paths:?}"
        );
    }
    assert!(paths.iter().all(|value| {
        !value
            .as_str()
            .is_some_and(|path| path.starts_with(".git/") || path == "proof/ignored.txt")
    }));

    let (status, file) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/file?workspacePath={PUBLIC}&path=proof%2Ftext.txt"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["workspacePath"], PUBLIC);
    assert_eq!(file["path"], "proof/text.txt");
    assert_eq!(file["name"], "text.txt");
    assert_eq!(file["contentType"], "text");
    assert_eq!(file["content"], "committed update\n");
    assert_eq!(file["size"], 17);
    assert!(file["updatedAt"].as_str().is_some());

    let (status, rendered) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/rendered/list?workspacePath={PUBLIC}&root=.artifacts"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rendered["workspacePath"], PUBLIC);
    assert_eq!(rendered["root"], ".artifacts");
    assert!(
        rendered["rootPath"]
            .as_str()
            .is_some_and(|path| path.ends_with("/.artifacts"))
    );
    let rendered_entries = rendered["entries"]
        .as_array()
        .ok_or("rendered entries missing")?;
    assert!(
        rendered_entries
            .iter()
            .any(|entry| entry["name"] == "summary.md"
                && entry["path"] == "reports/summary.md"
                && entry["type"] == "file"
                && entry["size"] == 16
                && entry["updatedAt"].as_str().is_some())
    );

    let (status, branch) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes?workspacePath={PUBLIC}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(branch["workspacePath"], PUBLIC);
    assert_eq!(branch["available"], true);
    let branch_changes = branch["changes"]
        .as_array()
        .ok_or("workspace changes missing")?;
    assert_eq!(
        change(branch_changes, "proof/text.txt").and_then(|entry| entry["status"].as_str()),
        Some("modified")
    );
    assert_eq!(
        change(branch_changes, "proof/committed.txt").and_then(|entry| entry["status"].as_str()),
        Some("added")
    );
    assert_eq!(
        change(branch_changes, "proof/bytes.bin").and_then(|entry| entry["status"].as_str()),
        Some("modified")
    );
    assert_eq!(
        change(branch_changes, "proof/dirty.txt").and_then(|entry| entry["status"].as_str()),
        Some("untracked")
    );

    let (status, patches) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=branch"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patches["workspacePath"], PUBLIC);
    assert_eq!(patches["available"], true);
    assert_eq!(patches["scope"], "branch");
    for path in [
        "proof/text.txt",
        "proof/committed.txt",
        "proof/bytes.bin",
        "proof/dirty.txt",
    ] {
        let patch = patches["patches"]
            .get(path)
            .and_then(Value::as_str)
            .ok_or("patch missing")?;
        assert!(
            patch.starts_with("diff --git "),
            "invalid patch for {path}: {patch}"
        );
        assert!(patch.ends_with('\n'));
    }
    assert!(
        patches["patches"]["proof/text.txt"]
            .as_str()
            .is_some_and(|s| s.contains("+committed update\n"))
    );
    assert!(
        patches["patches"]["proof/dirty.txt"]
            .as_str()
            .is_some_and(|s| s.contains("+uncommitted file\n"))
    );

    let (status, uncommitted) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=uncommitted"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(uncommitted["scope"], "uncommitted");
    let uncommitted_changes = uncommitted["changes"]
        .as_array()
        .ok_or("uncommitted changes missing")?;
    assert_eq!(uncommitted_changes.len(), 2);
    assert!(change(uncommitted_changes, "proof/bytes.bin").is_some());
    assert!(change(uncommitted_changes, "proof/dirty.txt").is_some());
    assert!(change(uncommitted_changes, "proof/text.txt").is_none());
    assert!(change(uncommitted_changes, "proof/committed.txt").is_none());
    assert_eq!(
        uncommitted["patches"]
            .as_object()
            .ok_or("uncommitted patch map missing")?
            .len(),
        2
    );

    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("/web/user-sessions/{PUBLIC}"),
            None
        )
        .await?,
        (StatusCode::OK, json!({"removed":true}))
    );
    for (path, query) in [
        ("/web/workspace/tree", format!("workspacePath={PUBLIC}")),
        ("/web/workspace/files", format!("workspacePath={PUBLIC}")),
        (
            "/web/workspace/file",
            format!("workspacePath={PUBLIC}&path=proof%2Ftext.txt"),
        ),
        (
            "/web/workspace/rendered/list",
            format!("workspacePath={PUBLIC}&root=.artifacts"),
        ),
    ] {
        let (status, body) =
            request(&router, Method::GET, &format!("{path}?{query}"), None).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
    }
    let (status, retired_changes) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes?workspacePath={PUBLIC}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        retired_changes,
        json!({"workspacePath":PUBLIC,"available":false,"changes":[]})
    );
    let (status, retired_patches) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=branch"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        retired_patches,
        json!({"workspacePath":PUBLIC,"available":false,"changes":[],"scope":"branch","patches":{},"omittedPatches":{}})
    );
    Ok(())
}

#[tokio::test]
async fn missing_comparison_base_is_not_a_clean_branch() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let checkout = native.checkout();
    git(&checkout, &["config", "user.name", "Fixture"])?;
    git(&checkout, &["config", "user.email", "fixture@localhost"])?;
    fs::write(checkout.join("proof/committed.txt"), "committed file\n")?;
    git(&checkout, &["add", "proof"])?;
    git(&checkout, &["commit", "-m", "Committed workspace changes"])?;
    for has_base in [true, false] {
        if has_base {
            git(&checkout, &["update-ref", "refs/remotes/origin/main", &pin])?;
        } else {
            git(&checkout, &["update-ref", "-d", "refs/remotes/origin/main"])?;
        }
        let (status, result) = request(
            &router,
            Method::GET,
            &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=branch"),
            None,
        )
        .await?;
        if has_base {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(result["changes"][0]["path"], "proof/committed.txt");
        } else {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_ne!(result["available"], true);
        }
    }

    fs::write(checkout.join("proof/text.txt"), "local edit\n")?;
    fs::write(checkout.join("proof/staged.txt"), "staged local file\n")?;
    git(&checkout, &["add", "proof/staged.txt"])?;
    fs::write(checkout.join("proof/uncommitted.txt"), "untracked local file\n")?;
    let (status, result) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=uncommitted"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["available"], true);
    assert_eq!(result["scope"], "uncommitted");
    assert_eq!(result["comparisonBase"], result["comparisonHead"]);
    let changes = result["changes"].as_array().ok_or("changes missing")?;
    assert_eq!(changes.len(), 3, "{changes:?}");
    assert!(change(changes, "proof/committed.txt").is_none());
    assert_eq!(
        change(changes, "proof/text.txt")
            .and_then(|entry| entry["status"].as_str()),
        Some("modified")
    );
    assert_eq!(
        change(changes, "proof/staged.txt")
            .and_then(|entry| entry["status"].as_str()),
        Some("added")
    );
    assert_eq!(
        change(changes, "proof/uncommitted.txt")
            .and_then(|entry| entry["status"].as_str()),
        Some("untracked")
    );
    let patches = result["patches"].as_object().ok_or("patches missing")?;
    assert_eq!(patches.len(), 3);
    assert!(patches.contains_key("proof/text.txt"));
    assert!(patches.contains_key("proof/staged.txt"));
    assert!(patches.contains_key("proof/uncommitted.txt"));
    Ok(())
}

#[tokio::test]
async fn invalid_comparison_revision_is_explicit_not_clean() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let checkout = native.checkout();
    git(&checkout, &["config", "user.name", "Fixture"])?;
    git(&checkout, &["config", "user.email", "fixture@localhost"])?;
    fs::write(checkout.join("proof/committed.txt"), "committed file\n")?;
    git(&checkout, &["add", "proof"])?;
    git(&checkout, &["commit", "-m", "Diverge from pin"])?;
    // Point origin/main at a tree object so merge-base rejects it as a revision.
    let tree = git(&checkout, &["rev-parse", "HEAD^{tree}"])?;
    git(
        &checkout,
        &["update-ref", "refs/remotes/origin/main", &tree],
    )?;
    let (status, result) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=branch"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_ne!(result["available"], json!(true));
    assert!(
        result["error"]
            .as_str()
            .is_some_and(|message| message.contains("Comparison base")),
        "{result}"
    );
    Ok(())
}

#[tokio::test]
async fn failed_git_diff_listing_is_explicit_not_clean() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let checkout = native.checkout();
    git(&checkout, &["config", "user.name", "Fixture"])?;
    git(&checkout, &["config", "user.email", "fixture@localhost"])?;
    // Only the comparison commit loses its tree. HEAD, status and merge-base
    // still work, so the request reaches the failing name-status command.
    let file = checkout.join("proof/comparison.txt");
    fs::write(&file, "comparison\n")?;
    git(&checkout, &["add", "proof"])?;
    git(&checkout, &["commit", "-m", "Comparison"])?;
    git(
        &checkout,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    )?;
    let tree = git(&checkout, &["rev-parse", "HEAD^{tree}"])?;
    fs::write(file, "head\n")?;
    git(&checkout, &["commit", "-am", "Head"])?;
    fs::remove_file(
        checkout
            .join(".git/objects")
            .join(&tree[..2])
            .join(&tree[2..]),
    )?;
    let (status, result) = request(
        &router,
        Method::GET,
        &format!("/web/workspace/changes/patches?workspacePath={PUBLIC}&scope=branch"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_ne!(result["available"], json!(true));
    assert!(
        result["error"]
            .as_str()
            .is_some_and(|message| message.contains("Git change listing failed")),
        "{result}"
    );
    Ok(())
}
