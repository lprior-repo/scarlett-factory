use super::*;
use crate::units::workspaces::SkillsRegistry;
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
    let mut stable_metadata = metadata_value;
    stable_metadata["installedAt"] = json!("2000-01-01T00:00:00.000Z");
    let installed_metadata = serde_json::to_vec_pretty(&stable_metadata)?;
    fs::write(dir.join(".meta.json"), &installed_metadata)?;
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
    let mut stable_metadata: Value = serde_json::from_slice(&fs::read(dir.join(".meta.json"))?)?;
    stable_metadata["installedAt"] = json!("2000-01-01T00:00:00.000Z");
    let metadata_after_update = serde_json::to_vec_pretty(&stable_metadata)?;
    fs::write(dir.join(".meta.json"), &metadata_after_update)?;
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

#[tokio::test]
async fn workspace_registry_install_rejects_oversized_and_traversing_bundles() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let service = Router::new().route(
        "/api/download/{owner}/{repo}/{skill}",
        get(move |uri: axum::http::Uri| async move {
            let files = match uri.path() {
                "/api/download/demo/tools/large" => vec![json!({
                    "path":"SKILL.md",
                    "contents":"x".repeat(3 * 1024 * 1024 + 1)
                })],
                "/api/download/demo/tools/traversal" => vec![
                    json!({"path":"SKILL.md","contents":"Review."}),
                    json!({"path":"../escape","contents":"secret"}),
                ],
                "/api/download/demo/tools/absolute" => vec![
                    json!({"path":"SKILL.md","contents":"Review."}),
                    json!({"path":"/tmp/escape","contents":"secret"}),
                ],
                "/api/download/demo/tools/many" => (0..257)
                    .map(|index| {
                        json!({"path":format!("references/file-{index}.txt"),"contents":"notes"})
                    })
                    .chain(std::iter::once(json!({"path":"SKILL.md","contents":"Review."})))
                    .collect(),
                _ => return (StatusCode::NOT_FOUND, Json(Value::Null)),
            };
            (StatusCode::OK, Json(json!({"files":files})))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = native
        .router()
        .layer(axum::Extension(SkillsRegistry(base)));
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let install = format!("{PREFIX}/{KEY}/skills-sh/install");
    for (name, expected) in [
        ("large", StatusCode::PAYLOAD_TOO_LARGE),
        ("many", StatusCode::PAYLOAD_TOO_LARGE),
        ("traversal", StatusCode::BAD_REQUEST),
        ("absolute", StatusCode::BAD_REQUEST),
    ] {
        let (status, body) = request(
            &router,
            Method::POST,
            &install,
            Some(json!({"owner":"demo","repo":"tools","skillName":name})),
        )
        .await?;
        assert_eq!(status, expected, "{name}: {body}");
        assert!(!native.checkout().join(format!(".agents/skills/{name}")).exists());
    }
    assert!(!native.checkout().join(".agents/escape").exists());
    assert!(!std::path::Path::new("/tmp/escape").exists());
    assert!(!native.checkout().join(".agents/skills/traversal").exists());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn workspace_registry_install_rejects_symlinked_skill_directories() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let service = Router::new().route(
        "/api/download/{owner}/{repo}/{skill}",
        get(|| async {
            (
                StatusCode::OK,
                Json(json!({"files":[
                    {"path":"SKILL.md","contents":"---\nname: audit\ndescription: Check\n---\nReview."},
                    {"path":"references/notes.txt","contents":"notes"}
                ]})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = native
        .router()
        .layer(axum::Extension(SkillsRegistry(base)));
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let install = format!("{PREFIX}/{KEY}/skills-sh/install");
    let input = json!({"owner":"demo","repo":"tools","skillName":"audit"});
    let dir = native.checkout().join(".agents/skills/audit");
    fs::create_dir_all(dir.join("references"))?;
    fs::write(
        dir.join(".meta.json"),
        json!({"skillName":"audit","owner":"demo","repo":"tools"}).to_string(),
    )?;
    fs::write(dir.join("SKILL.md"), "local")?;
    let outside = native.temp.path().join("outside-secret");
    fs::write(&outside, "secret")?;
    std::os::unix::fs::symlink(&outside, dir.join("references/notes.txt"))?;
    let (status, body) = request(&router, Method::POST, &install, Some(input.clone())).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(fs::read_to_string(&outside)?, "secret");
    assert_eq!(fs::read_to_string(dir.join("SKILL.md"))?, "local");
    fs::remove_file(dir.join("references/notes.txt"))?;
    std::os::unix::fs::symlink(&outside, dir.join("references/escape"))?;
    let (status, body) = request(&router, Method::POST, &install, Some(input)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(fs::read_to_string(&outside)?, "secret");
    assert_eq!(fs::read_to_string(dir.join("SKILL.md"))?, "local");
    server.abort();
    Ok(())
}

#[tokio::test]
async fn workspace_registry_install_reports_upstream_timeout() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let service = Router::new().route(
        "/api/download/{owner}/{repo}/{skill}",
        get(|| async {
            std::future::pending::<()>().await;
            (StatusCode::OK, Json(Value::Null))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = native
        .router()
        .layer(axum::Extension(SkillsRegistry(base)));
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let install = format!("{PREFIX}/{KEY}/skills-sh/install");
    tokio::time::pause();
    let task = tokio::spawn(async move {
        request(
            &router,
            Method::POST,
            &install,
            Some(json!({"owner":"demo","repo":"tools","skillName":"audit"})),
        )
        .await
        .map_err(|e| Box::<dyn std::error::Error + Send + Sync>::from(format!("{e}")))
    });
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    let (status, body) = task.await?.map_err(|error| error.to_string())?;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{body}");
    assert_eq!(body, json!({"error":"Skills API timed out after 30s"}));
    assert!(!native.checkout().join(".agents/skills/audit").exists());
    server.abort();
    Ok(())
}
