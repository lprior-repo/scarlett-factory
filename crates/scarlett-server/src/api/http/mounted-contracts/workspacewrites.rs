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

#[tokio::test]
async fn workspace_filesystem_supports_editable_checkout_operations() -> TestResult {
    let native = mapped(true, Some("yes"), true).await?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let base = format!("{PREFIX}/{KEY}");
    let (status, body) = request(
        &router,
        Method::POST,
        &format!("{base}/fs/mkdir"),
        Some(json!({"path":"new/dir","recursive":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(
        &router,
        Method::POST,
        &format!("{base}/fs/write"),
        Some(json!({"path":"new/dir/data.bin","content":"AP9B","encoding":"base64"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fs::read(native.checkout().join("new/dir/data.bin"))?,
        [0, 255, 65]
    );
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{base}/fs/read?path=new%2Fdir%2Fdata.bin&encoding=base64"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["content"], "AP9B");
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{base}/fs/stat?path=new%2Fdir%2Fdata.bin"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["type"], "file");
    assert_eq!(body["size"], 3);
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{base}/fs/list?path=new&recursive=true"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["entries"]
            .as_array()
            .ok_or("missing entries")?
            .iter()
            .any(|entry| entry["name"] == "dir/data.bin")
    );
    let (status, body) = request(
        &router,
        Method::DELETE,
        &format!("{base}/fs/delete?path=new&recursive=true"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!native.checkout().join("new").exists());
    assert_eq!(
        request(
            &router,
            Method::GET,
            &format!("{base}/fs/read?path=new%2Fdir%2Fdata.bin"),
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test]
async fn workspace_filesystem_rejects_readonly_writes_and_unsafe_paths() -> TestResult {
    let native = mapped(true, Some("yes"), false).await?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::OK);
    let base = format!("{PREFIX}/{KEY}");
    for (route, body) in [
        (
            "fs/write",
            json!({"path":"proof/text.txt","content":"changed"}),
        ),
        ("fs/mkdir", json!({"path":"new"})),
    ] {
        assert_eq!(
            request(
                &router,
                Method::POST,
                &format!("{base}/{route}"),
                Some(body)
            )
            .await?
            .0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("{base}/fs/delete?path=proof%2Ftext.txt"),
            None
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fs::read_to_string(native.checkout().join("proof/text.txt"))?,
        "snapshot λ\n"
    );
    assert_eq!(
        request(
            &router,
            Method::GET,
            &format!("{base}/fs/read?path=..%2Foutside"),
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(&router, Method::GET, &format!("{base}/fs/read"), None)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}
