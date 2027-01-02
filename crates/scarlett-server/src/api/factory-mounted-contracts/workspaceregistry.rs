use super::*;
use crate::units::factory_scarlett_api_workspaces::SkillsRegistry;
use axum::{Json, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn workspace_registry_installs_updates_and_protects_local_skills() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let revision = Arc::new(AtomicUsize::new(0));
    let downloads = Arc::new(AtomicUsize::new(0));
    let revision_counter = revision.clone();
    let download_counter = downloads.clone();
    let service = Router::new().route(
        "/api/download/{owner}/{repo}/{skill}",
        get(move |uri: axum::http::Uri| {
            let revision_counter = revision_counter.clone();
            let download_counter = download_counter.clone();
            async move {
                download_counter.fetch_add(1, Ordering::SeqCst);
                let path = uri.path();
                if path != "/api/download/demo/tools/audit" {
                    return (StatusCode::NOT_FOUND, Json(Value::Null));
                }
                let current = revision_counter.load(Ordering::SeqCst);
                let (instruction, fail) = match current {
                    0 => ("Review revision 0.", false),
                    1 => ("Review revision 1.", false),
                    _ => ("Review failed revision.", true),
                };
                if fail {
                    return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
                }
                (
                    StatusCode::OK,
                    Json(json!({"files":[
                        {"path":"SKILL.md","contents":format!("---\nname: audit\ndescription: Check a change\n---\n{instruction}")},
                        {"path":"references/notes.txt","contents":"notes"}
                    ]})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = native
        .router()
        .layer(axum::Extension(SkillsRegistry(base.clone())));
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let root = format!("{PREFIX}/{KEY}");
    let install = format!("{root}/skills-sh/install");
    let update = format!("{root}/skills-sh/update");
    let remove = format!("{root}/skills-sh/remove");
    let readonly = mapped(true, Some("yes"), false).await?;
    let readonly_router = readonly
        .router()
        .layer(axum::Extension(SkillsRegistry("http://127.0.0.1:1".into())));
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
    for (owner, repo, name) in [
        ("demo", "tools", "different"),
        ("wrong-owner", "tools", "audit"),
        ("demo", "wrong-repo", "audit"),
    ] {
        let (status, body) = request(
            &router,
            Method::POST,
            &install,
            Some(json!({"owner":owner,"repo":repo,"skillName":name})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
    }
    assert!(!dir.exists());
    let (status, installed) = request(&router, Method::POST, &install, Some(input.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(
        installed,
        json!({"success":true,"skillName":"audit","installedPath":path,"filesWritten":3})
    );
    let installed_metadata = fs::read(dir.join(".meta.json"))?;
    let metadata_value = serde_json::from_slice::<Value>(&installed_metadata)?;
    assert_eq!(metadata_value["skillName"], "audit");
    assert_eq!(metadata_value["owner"], "demo");
    assert_eq!(metadata_value["repo"], "tools");
    assert!(metadata_value.get("branch").is_none());
    assert!(metadata_value["installedAt"].is_string());
    let install_replay = request(&router, Method::POST, &install, Some(input.clone())).await?;
    assert_eq!(
        install_replay,
        (
            StatusCode::OK,
            json!({"success":true,"skillName":"audit","installedPath":path,"filesWritten":3})
        )
    );
    assert_eq!(fs::read(dir.join(".meta.json"))?, installed_metadata);
    let detail = format!("{root}/skills/audit");
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.1["instructions"],
        "Review revision 0."
    );
    revision.store(1, Ordering::SeqCst);
    let result = request(&router, Method::POST, &update, Some(json!({}))).await?;
    assert_eq!(
        result,
        (
            StatusCode::OK,
            json!({"updated":[{"skillName":"audit","success":true,"filesWritten":3}]})
        )
    );
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.1["instructions"],
        "Review revision 1."
    );
    let metadata_after_update = fs::read(dir.join(".meta.json"))?;
    let replay = request(&router, Method::POST, &update, Some(target.clone())).await?;
    assert_eq!(
        replay,
        (
            StatusCode::OK,
            json!({"updated":[{"skillName":"audit","success":true,"filesWritten":3}]})
        )
    );
    assert_eq!(fs::read(dir.join(".meta.json"))?, metadata_after_update);
    let before_failure = fs::read(dir.join("SKILL.md"))?;
    let before_failure_metadata = fs::read(dir.join(".meta.json"))?;
    revision.store(2, Ordering::SeqCst);
    let (status, rejected) = request(&router, Method::POST, &update, Some(target.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{rejected}");
    assert_eq!(
        rejected,
        json!({"updated":[{"skillName":"audit","success":false,"error":"Skills API error: 503 Service Unavailable"}]})
    );
    assert_eq!(fs::read(dir.join("SKILL.md"))?, before_failure);
    assert_eq!(fs::read(dir.join(".meta.json"))?, before_failure_metadata);
    assert!(!native.checkout().join(".agents/outside").exists());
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
    let before_remove = downloads.load(Ordering::SeqCst);
    assert_eq!(
        request(&router, Method::POST, &remove, Some(target)).await?,
        (
            StatusCode::OK,
            json!({"success":true,"skillName":"audit","removedPath":path})
        )
    );
    assert_eq!(downloads.load(Ordering::SeqCst), before_remove);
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
    server.abort();
    Ok(())
}
