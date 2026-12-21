use super::*;
use crate::units::factory_scarlett_api_workspaces::SkillsRegistry;
use axum::{Json, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn workspace_registry_updates_binary_assets_and_protects_local_skills() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let catalogue = calls.clone();
    let service=Router::new()
        .route("/api/skills/demo/tools/audit/files",get(move || async move {
            let n=catalogue.fetch_add(1,Ordering::SeqCst);
            let path=if n==5 {"../../outside"} else {"assets/icon.bin"};
            let revision=if n<2 {0} else {1};
            let branch=if n==4 {2} else {revision};
            Json(json!({"skillId":"audit","owner":"demo","repo":"tools","branch":format!("release-{branch}"),"files":[
                {"path":"SKILL.md","encoding":"utf-8","content":format!("---\nname: audit\ndescription: Check a change\n---\nReview revision {revision}.")},
                {"path":path,"encoding":"base64","content":if revision==0 {"AP+A"} else {"/wAB"}}
            ]}))
        }))
        .route("/api/skills/demo/tools/different/files",get(|| async {
            Json(json!({"skillId":"audit","owner":"demo","repo":"tools","branch":"main","files":[
                {"path":"SKILL.md","encoding":"utf-8","content":"mismatched bundle"}
            ]}))
        }))
        .route("/api/skills/wrong-owner/tools/audit/files",get(|| async {
            Json(json!({"skillId":"audit","owner":"intruder","repo":"tools","branch":"main","files":[
                {"path":"SKILL.md","encoding":"utf-8","content":"wrong owner"}
            ]}))
        }))
        .route("/api/skills/demo/wrong-repo/audit/files",get(|| async {
            Json(json!({"skillId":"audit","owner":"demo","repo":"intruder","branch":"main","files":[
                {"path":"SKILL.md","encoding":"utf-8","content":"wrong repo"}
            ]}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = native.router().layer(axum::Extension(SkillsRegistry(base)));
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let root = format!("{PREFIX}/{KEY}");
    let install = format!("{root}/skills-sh/install");
    let update = format!("{root}/skills-sh/update");
    let remove = format!("{root}/skills-sh/remove");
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
    assert_eq!(mismatch.0, StatusCode::BAD_REQUEST);
    assert!(!native.checkout().join(".agents/skills/different").exists());
    let wrong_owner = request(
        &router,
        Method::POST,
        &install,
        Some(json!({"owner":"wrong-owner","repo":"tools","skillName":"audit"})),
    )
    .await?;
    assert_eq!(wrong_owner.0, StatusCode::BAD_REQUEST);
    let wrong_repo = request(
        &router,
        Method::POST,
        &install,
        Some(json!({"owner":"demo","repo":"wrong-repo","skillName":"audit"})),
    )
    .await?;
    assert_eq!(wrong_repo.0, StatusCode::BAD_REQUEST);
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
        "release-1"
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
    let (status, rejected) = request(&router, Method::POST, &update, Some(target.clone())).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rejected["updated"][0]["success"], false);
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
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    server.abort();
    Ok(())
}
