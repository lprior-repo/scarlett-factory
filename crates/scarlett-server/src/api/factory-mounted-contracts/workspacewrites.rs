use super::*;

#[path = "workspaceregistry.rs"]
mod registry;

async fn mapped(native_only: bool, flag: Option<&str>, writable: bool) -> TestResult<Native> {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let path = native.temp.path().join("operator-map.json");
    let mut mapping: Value = serde_json::from_slice(&fs::read(&path)?)?;
    mapping[0]["writable"] = json!(writable);
    fs::write(&path, serde_json::to_vec(&mapping)?)?;
    native.storage.session_workspace_map = Some(Arc::new(Mappings::load_with_policy(
        &path,
        native_only,
        flag,
    )?));
    Ok(native)
}

async fn api(
    router: &Router,
    method: Method,
    tail: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    request(router, method, &format!("{PREFIX}/{KEY}/fs/{tail}"), body).await
}

#[tokio::test]
async fn workspace_edits_survive_restart_and_are_removed_on_session_deletion() -> TestResult {
    let mut native = mapped(true, Some("yes"), true).await?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let detail = format!("{PREFIX}/{KEY}");
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.1["filesystem"]["readOnly"],
        false
    );
    assert_eq!(
        request(&router, Method::GET, PREFIX, None).await?.1["workspaces"][0]["safety"]["readOnly"],
        false
    );
    let dir = json!({"path":"new/sub"});
    for _ in 0..2 {
        assert_eq!(
            api(&router, Method::POST, "mkdir", Some(dir.clone())).await?,
            (StatusCode::OK, json!({"success":true,"path":"new/sub"}))
        );
    }
    assert!(native.checkout().join("new/sub").is_dir());
    assert_eq!(
        api(
            &router,
            Method::POST,
            "mkdir",
            Some(json!({"path":"new/sub","recursive":false}))
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        api(
            &router,
            Method::POST,
            "write",
            Some(json!({"path":"missing/a","recursive":false,"content":"no"}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api(
            &router,
            Method::POST,
            "write",
            Some(json!({"path":"new/sub/x.bin","encoding":"base64","content":"AP9BgA=="}))
        )
        .await?,
        (
            StatusCode::OK,
            json!({"success":true,"path":"new/sub/x.bin"})
        )
    );
    assert_eq!(
        fs::read(native.checkout().join("new/sub/x.bin"))?,
        [0, 255, 65, 128]
    );
    for content in ["+/8", "-_8", "- _8=\n"] {
        let payload = json!({"path":"new/sub/alternate.bin","encoding":"base64","content":content});
        let (status, result) = api(&router, Method::POST, "write", Some(payload)).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(
            fs::read(native.checkout().join("new/sub/alternate.bin"))?,
            [251, 255]
        );
    }
    assert_eq!(
        api(
            &router,
            Method::POST,
            "write",
            Some(json!({"path":"proof/text.txt","content":"saved λ"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    drop(router);
    native.restart_registry()?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    assert_eq!(
        api(&router, Method::GET, "read?path=proof%2Ftext.txt", None)
            .await?
            .1["content"],
        "saved λ"
    );
    assert_eq!(
        api(&router, Method::DELETE, "delete?path=new", None)
            .await?
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        api(
            &router,
            Method::DELETE,
            "delete?path=new&recursive=true",
            None
        )
        .await?,
        (StatusCode::OK, json!({"success":true,"path":"new"}))
    );
    assert!(!native.checkout().join("new").exists());
    assert_eq!(
        api(
            &router,
            Method::DELETE,
            "delete?path=proof%2Fbytes.bin",
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert!(!native.checkout().join("proof/bytes.bin").exists());
    assert_eq!(
        api(&router, Method::DELETE, "delete?path=new", None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api(&router, Method::DELETE, "delete?path=new&force=true", None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("/web/user-sessions/{PUBLIC}"),
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert!(!native.checkout().exists());
    Ok(())
}

#[tokio::test]
async fn workspace_edits_require_all_grants() -> TestResult {
    for (native_only, flag, writable) in [
        (true, None, true),
        (false, Some("yes"), true),
        (true, Some("yes"), false),
    ] {
        let native = mapped(native_only, flag, writable).await?;
        let router = native.router();
        assert_eq!(start(&router).await?.0, StatusCode::OK);
        assert_eq!(
            api(
                &router,
                Method::POST,
                "write",
                Some(json!({"path":"proof/text.txt","content":"refused","writable":true}))
            )
            .await?
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            fs::read_to_string(native.checkout().join("proof/text.txt"))?,
            "snapshot λ\n"
        );
    }
    Ok(())
}

#[tokio::test]
async fn workspace_mutations_recheck_scope_and_reject_unsafe_trees_before_deletion() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let outside = native.temp.path().join("sentinel");
    fs::write(&outside, b"safe")?;
    std::os::unix::fs::symlink(&outside, native.checkout().join("proof/link"))?;
    fs::hard_link(&outside, native.checkout().join("hardlink"))?;
    for path in [
        "/",
        "../sentinel",
        "proof/link",
        "hardlink",
        ".git/config",
        ".scarlett-write-test",
    ] {
        assert_eq!(
            api(
                &router,
                Method::POST,
                "write",
                Some(json!({"path":path,"content":"no"}))
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
    assert_eq!(
        api(
            &router,
            Method::DELETE,
            "delete?path=proof&recursive=true",
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(fs::read(outside)?, b"safe");
    assert_eq!(
        api(
            &router,
            Method::POST,
            "write",
            Some(json!({"path":"proof/text.txt","encoding":"base64","content":"!"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        api(
            &router,
            Method::POST,
            "write",
            Some(json!({"path":"proof/text.txt","content":"x".repeat(3*1024*1024+1)}))
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let entry = native
        .storage
        .sessions
        .registered_workspace(KEY)
        .ok_or("workspace absent")?;
    let held = entry
        .try_read(
            &native.storage.pool,
            native.storage.integrations,
            "local",
            "local",
        )?
        .ok_or("lease unavailable")?;
    assert_eq!(
        api(
            &router,
            Method::DELETE,
            "delete?path=proof%2Ftext.txt",
            None
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    drop(held);
    sqlx::query("UPDATE source_control_sessions SET user_id='different' WHERE id=$1::uuid")
        .bind(ROW)
        .execute(&native.storage.pool)
        .await?;
    assert_eq!(
        api(
            &router,
            Method::DELETE,
            "delete?path=proof%2Ftext.txt",
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fs::read_to_string(native.checkout().join("proof/text.txt"))?,
        "snapshot λ\n"
    );
    Ok(())
}
