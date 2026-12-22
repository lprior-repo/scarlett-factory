use super::*;

#[tokio::test]
async fn mounted_workspace_view_and_file_stat_return_raw_sdk_results() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::create_dir_all(fixture.checkout.join("src"))?;
    fs::write(
        fixture.checkout.join("src/guide.txt"),
        "alpha\nbeta\ngamma\ndelta\n",
    )?;
    let query = format!("?workspaceId={}", fixture.binding.key());

    let (status, view) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/view/execute{query}"),
            Some(json!({"data":{"path":"src/guide.txt","offset":2,"limit":2}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view.as_str(),
        Some("src/guide.txt (lines 2-3 of 5, 23 bytes)\n     2→beta\n     3→gamma")
    );

    let (status, raw_view) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/view/execute{query}"),
            Some(json!({"data":{"path":"src/guide.txt","showLineNumbers":false}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{raw_view}");
    assert_eq!(
        raw_view.as_str(),
        Some("src/guide.txt (23 bytes)\nalpha\nbeta\ngamma\ndelta\n")
    );

    let (status, stat) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/file_stat/execute{query}"),
            Some(json!({"data":{"path":"src/guide.txt"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{stat}");
    assert!(
        stat.as_str().is_some_and(
            |stat| stat.starts_with("src/guide.txt Type: file Size: 23 bytes Modified: ")
        ),
        "{stat}"
    );

    let (status, absent) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/file_stat/execute{query}"),
            Some(json!({"data":{"path":"src/missing.txt"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{absent}");
    assert_eq!(absent, json!("src/missing.txt: not found"));
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_view_keeps_unconfigured_binary_metadata_only() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(
        fixture.checkout.join("archive.zip"),
        [0x50, 0x4b, 0x03, 0x04, 0xff],
    )?;
    let query = format!("?workspaceId={}", fixture.binding.key());

    let (status, default_view) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/view/execute{query}"),
            Some(json!({"data":{"path":"archive.zip"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{default_view}");
    assert_eq!(
        default_view.as_str(),
        Some(
            "archive.zip (5 bytes, application/zip) — binary file not readable as text. Pass an explicit `encoding` (e.g. `base64`) to read the raw bytes, or configure `mediaTypes` on the read_file tool to surface it as a media part."
        )
    );

    let (status, encoded) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/view/execute{query}"),
            Some(json!({"data":{"path":"archive.zip","encoding":"hex"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{encoded}");
    assert_eq!(
        encoded.as_str(),
        Some("archive.zip (5 bytes, hex)\n504b0304ff")
    );
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_view_returns_supported_media_as_a_raw_media_value() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    fs::write(fixture.checkout.join("image.png"), png)?;
    let query = format!("?workspaceId={}", fixture.binding.key());

    let (status, media) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/view/execute{query}"),
            Some(json!({"data":{"path":"image.png"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{media}");
    assert_eq!(media["__workspaceMedia"], true);
    assert_eq!(media["text"], "image.png (12 bytes, image/png)");
    assert_eq!(media["mediaType"], "image/png");
    assert_eq!(media["data"], "iVBORw0KGgoAAAAA");
    Ok(())
}

#[tokio::test]
async fn direct_workspace_tools_require_a_live_scoped_checkout() -> TestResult {
    let fixture = Fixture::new().await?;
    let id = fixture.binding.key();
    let payload = json!({"data":{"path":"guide.txt","workspaceId":id}});
    for (query, expected) in [
        (String::new(), StatusCode::BAD_REQUEST),
        (
            format!("?workspaceId={id}&workspaceId={id}"),
            StatusCode::BAD_REQUEST,
        ),
        (format!("?workspaceId={id}"), StatusCode::NOT_FOUND),
    ] {
        let (status, body) = fixture
            .request(
                Method::POST,
                &format!("/api/tools/view/execute{query}"),
                Some(payload.clone()),
            )
            .await?;
        assert_eq!(status, expected, "{body}");
    }
    fixture.publish().await?;
    let (status, body) = fixture
        .request(
            Method::POST,
            &format!("/api/tools/view/execute?workspaceId={id}"),
            Some(json!({"data":{"path":"../outside.txt"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}
