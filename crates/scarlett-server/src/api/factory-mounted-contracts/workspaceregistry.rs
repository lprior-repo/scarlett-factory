use super::*;
use crate::units::factory_scarlett_api_workspaces::SkillsRegistryGitHub;
use axum::{Json, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn workspace_registry_updates_binary_assets_and_protects_local_skills() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let branch_calls = Arc::new(AtomicUsize::new(0));
    let branch_counter = branch_calls.clone();
    let tree_calls = calls.clone();
    let service = Router::new()
        .route("/repos/demo/tools", get(move || {
            let branch_counter = branch_counter.clone();
            async move {
                let branch = match branch_counter.fetch_add(1, Ordering::SeqCst) {
                    0..=2 => "release-1",
                    3..=5 => "release-2",
                    _ => "release-3",
                };
                Json(json!({"default_branch":branch}))
            }
        }))
        .route("/repos/demo/tools/commits/release-1", get(|| async { Json(json!({"sha":"0000000000000000000000000000000000000000"})) }))
        .route("/repos/demo/tools/commits/release-2", get(|| async { Json(json!({"sha":"1111111111111111111111111111111111111111"})) }))
        .route("/repos/demo/tools/commits/release-3", get(|| async { Json(json!({"sha":"3333333333333333333333333333333333333333"})) }))
        .route("/repos/demo/tools/git/trees/{sha}", get(move || {
            let tree_calls = tree_calls.clone();
            async move {
                tree_calls.fetch_add(1, Ordering::SeqCst);
                Json(json!({"truncated":false,"tree":[
                    {"path":"skills/audit/SKILL.md","mode":"100644","type":"blob","size":90},
                    {"path":"skills/audit/assets/icon.bin","mode":"100755","type":"blob","size":3},
                    {"path":"skills/audit/unsafe:link","mode":"100644","type":"blob","size":5},
                    {"path":"skills/audit/symlink","mode":"120000","type":"blob","size":6},
                    {"path":"skills/audit/submodule","mode":"160000","type":"commit","size":null},
                    {"path":"skills/audit/../escape","mode":"100644","type":"blob","size":7}
                ]}))
            }
        }))
        .route("/repos/demo/different", get(|| async { Json(json!({"default_branch":"main"})) }))
        .route("/repos/demo/different/commits/main", get(|| async { Json(json!({"sha":"4444444444444444444444444444444444444444"})) }))
        .route("/repos/demo/different/commits/HEAD", get(|| async { Json(json!({"sha":"4444444444444444444444444444444444444444"})) }))
        .route("/repos/demo/different/git/trees/{sha}", get(|| async { Json(json!({"truncated":false,"tree":[]})) }))
        .route("/repos/wrong-owner/tools", get(|| async { Json(json!({"default_branch":"main"})) }))
        .route("/repos/wrong-owner/tools/commits/main", get(|| async { Json(json!({"sha":"5555555555555555555555555555555555555555"})) }))
        .route("/repos/wrong-owner/tools/commits/HEAD", get(|| async { Json(json!({"sha":"5555555555555555555555555555555555555555"})) }))
        .route("/repos/wrong-owner/tools/git/trees/{sha}", get(|| async { Json(json!({"truncated":false,"tree":[]})) }))
        .route("/repos/demo/wrong-repo", get(|| async { Json(json!({"default_branch":"main"})) }))
        .route("/repos/demo/wrong-repo/commits/main", get(|| async { Json(json!({"sha":"6666666666666666666666666666666666666666"})) }))
        .route("/repos/demo/wrong-repo/commits/HEAD", get(|| async { Json(json!({"sha":"6666666666666666666666666666666666666666"})) }))
        .route("/repos/demo/wrong-repo/git/trees/{sha}", get(|| async { Json(json!({"truncated":false,"tree":[]})) }));
    let raw_calls = Arc::new(AtomicUsize::new(0));
    let raw_counter = raw_calls.clone();
    let raw_service = Router::new().route(
        "/{*path}",
        get(move |uri: axum::http::Uri| {
            let raw_counter = raw_counter.clone();
            async move {
                use axum::response::IntoResponse;
                raw_counter.fetch_add(1, Ordering::SeqCst);
                let sha = uri.path().split('/').nth(3).unwrap_or_default();
                let (instruction, asset) = match sha {
                    "0000000000000000000000000000000000000000" => {
                        ("Review revision 0.", vec![0, 255, 128])
                    }
                    "1111111111111111111111111111111111111111" => {
                        ("Review revision 1.", vec![255, 0, 1])
                    }
                    "2222222222222222222222222222222222222222" => {
                        ("Review revision 2.", vec![1, 2, 3])
                    }
                    "3333333333333333333333333333333333333333" => {
                        ("Review failed revision.", vec![9, 9, 9])
                    }
                    _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
                };
                match uri.path().rsplit('/').next() {
                    Some("SKILL.md") => {
                        format!("---\nname: audit\ndescription: Check a change\n---\n{instruction}")
                            .into_response()
                    }
                    Some("icon.bin") if sha == "3333333333333333333333333333333333333333" => {
                        (StatusCode::NOT_FOUND, "delayed file failure").into_response()
                    }
                    Some("icon.bin") => asset.into_response(),
                    _ => (StatusCode::NOT_FOUND, "not found").into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let api = format!("http://{}", listener.local_addr()?);
    let raw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let raw = format!("http://{}", raw_listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let raw_server = tokio::spawn(async move { axum::serve(raw_listener, raw_service).await });
    let registry_api = api.clone();
    let registry_raw = raw.clone();
    let router = native.router().layer(axum::Extension(SkillsRegistryGitHub {
        api: registry_api,
        raw: registry_raw,
    }));
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let root = format!("{PREFIX}/{KEY}");
    let install = format!("{root}/skills-sh/install");
    let update = format!("{root}/skills-sh/update");
    let remove = format!("{root}/skills-sh/remove");
    let readonly = mapped(true, Some("yes"), false).await?;
    let readonly_router = readonly
        .router()
        .layer(axum::Extension(SkillsRegistryGitHub {
            api: "http://127.0.0.1:1".into(),
            raw: "http://127.0.0.1:1".into(),
        }));
    assert_eq!(start(&readonly_router).await?.0, StatusCode::OK);
    for endpoint in ["skills-sh/install", "skills-sh/update", "skills-sh/remove"] {
        let (status, _) = request(
            &readonly_router,
            Method::POST,
            &format!("{PREFIX}/{KEY}/{endpoint}"),
            Some(json!({"owner":"demo","repo":"tools","skillName":"audit"})),
        )
        .await?;
        assert_ne!(status, StatusCode::OK);
    }
    assert!(!readonly.checkout().join(".agents/skills/audit").exists());
    let input = json!({"owner":"demo","repo":"tools","skillName":"audit"});
    let target = json!({"skillName":"audit"});
    let path = ".agents/skills/audit";
    let dir = native.checkout().join(path);
    let mismatch = request(
        &router,
        Method::POST,
        &install,
        Some(json!({"owner":"demo","repo":"tools","skillName":"different"})),
    )
    .await?;
    assert_eq!(mismatch.0, StatusCode::NOT_FOUND, "{mismatch:?}");
    assert!(!native.checkout().join(".agents/skills/different").exists());
    let wrong_owner = request(
        &router,
        Method::POST,
        &install,
        Some(json!({"owner":"wrong-owner","repo":"tools","skillName":"audit"})),
    )
    .await?;
    assert_eq!(wrong_owner.0, StatusCode::NOT_FOUND, "{wrong_owner:?}");
    let wrong_repo = request(
        &router,
        Method::POST,
        &install,
        Some(json!({"owner":"demo","repo":"wrong-repo","skillName":"audit"})),
    )
    .await?;
    assert_eq!(wrong_repo.0, StatusCode::NOT_FOUND, "{wrong_repo:?}");
    assert!(!dir.exists());
    assert!(!native.checkout().join(".agents/skills/different").exists());
    let (status, installed) = request(&router, Method::POST, &install, Some(input.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(
        installed,
        json!({"success":true,"skillName":"audit","installedPath":path,"filesWritten":3})
    );
    assert_eq!(fs::read(dir.join("assets/icon.bin"))?, [0, 255, 128]);
    let installed_metadata = fs::read(dir.join(".meta.json"))?;
    let install_replay = request(&router, Method::POST, &install, Some(input.clone())).await?;
    assert_eq!(
        install_replay,
        (
            StatusCode::OK,
            json!({"success":true,"skillName":"audit","installedPath":path,"filesWritten":3})
        )
    );
    assert_eq!(fs::read(dir.join(".meta.json"))?, installed_metadata);
    assert_eq!(fs::read(dir.join("assets/icon.bin"))?, [0, 255, 128]);
    let detail = format!("{root}/skills/audit");
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.1["instructions"],
        "Review revision 0."
    );
    let result = request(&router, Method::POST, &update, Some(json!({}))).await?;
    assert_eq!(
        result,
        (
            StatusCode::OK,
            json!({"updated":[{"skillName":"audit","success":true,"filesWritten":3}]})
        )
    );
    assert_eq!(fs::read(dir.join("assets/icon.bin"))?, [255, 0, 1]);
    let metadata_after_update = fs::read(dir.join(".meta.json"))?;
    assert_eq!(
        serde_json::from_slice::<Value>(&metadata_after_update)?["branch"],
        "release-2"
    );
    let installed_before_failure = fs::read(dir.join("SKILL.md"))?;
    let replay = request(&router, Method::POST, &update, Some(target.clone())).await?;
    assert_eq!(
        replay,
        (
            StatusCode::OK,
            json!({"updated":[{"skillName":"audit","success":true,"filesWritten":3}]})
        )
    );
    assert_eq!(fs::read(dir.join(".meta.json"))?, metadata_after_update);
    assert_eq!(fs::read(dir.join("assets/icon.bin"))?, [255, 0, 1]);
    assert_eq!(fs::read(dir.join("SKILL.md"))?, installed_before_failure);
    let branch_only_update = request(&router, Method::POST, &update, Some(target.clone())).await?;
    assert_eq!(
        branch_only_update,
        (
            StatusCode::OK,
            json!({"updated":[{"skillName":"audit","success":true,"filesWritten":3}]})
        )
    );
    let branch_metadata = fs::read(dir.join(".meta.json"))?;
    assert_eq!(
        serde_json::from_slice::<Value>(&branch_metadata)?["branch"],
        "release-2"
    );
    assert_eq!(fs::read(dir.join("assets/icon.bin"))?, [255, 0, 1]);
    let before_delayed_failure = fs::read(dir.join("SKILL.md"))?;
    let before_delayed_asset_failure = fs::read(dir.join("assets/icon.bin"))?;
    let before_delayed_metadata_failure = fs::read(dir.join(".meta.json"))?;
    let (status, rejected) = request(&router, Method::POST, &update, Some(target.clone())).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{rejected}");
    assert_eq!(
        rejected["error"],
        "GitHub skill update failed: GitHub API error: 404"
    );
    assert_eq!(fs::read(dir.join("SKILL.md"))?, before_delayed_failure);
    assert_eq!(
        fs::read(dir.join("assets/icon.bin"))?,
        before_delayed_asset_failure
    );
    assert_eq!(
        fs::read(dir.join(".meta.json"))?,
        before_delayed_metadata_failure
    );
    assert!(!native.checkout().join(".agents/outside").exists());
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.1["instructions"],
        "Review revision 1."
    );
    let local = native.checkout().join(".agents/skills/local");
    fs::create_dir(&local)?;
    fs::write(local.join("SKILL.md"), "local notes")?;
    assert_eq!(
        request(
            &router,
            Method::POST,
            &remove,
            Some(json!({"skillName":"local"}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(fs::read_to_string(local.join("SKILL.md"))?, "local notes");
    assert_eq!(
        request(
            &router,
            Method::POST,
            &remove,
            Some(json!({"skillName":"../local"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    raw_calls.store(10, Ordering::SeqCst);
    assert_eq!(
        request(&router, Method::POST, &remove, Some(target)).await?,
        (
            StatusCode::OK,
            json!({"success":true,"skillName":"audit","removedPath":path})
        )
    );
    assert!(!dir.exists());
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.0,
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE source_control_sessions SET org_id='revoked' WHERE id=$1::uuid")
        .bind(ROW)
        .execute(&native.storage.pool)
        .await?;
    assert_eq!(
        request(&router, Method::POST, &install, Some(input))
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(calls.load(Ordering::SeqCst), 7);
    server.abort();
    raw_server.abort();
    Ok(())
}
