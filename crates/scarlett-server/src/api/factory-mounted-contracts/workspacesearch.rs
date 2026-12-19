use super::*;

#[tokio::test]
async fn mounted_workspace_reindex_replaces_the_document_at_its_path() -> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    fixture.publish().await?;
    let path = "notes/change.txt";
    fs::create_dir_all(fixture.checkout.join("notes"))?;
    let initial = "obsolete_marker\nshared_context\n";
    let replacement = "fresh_marker\nshared_context updated\n";
    fs::write(fixture.checkout.join(path), initial)?;
    let index = format!("/{KEY}/index");
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path":path,"content":initial})),
            )
            .await?,
        (StatusCode::OK, json!({"success":true,"path":path}),)
    );

    fs::write(fixture.checkout.join(path), replacement)?;
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path":path,"content":replacement})),
            )
            .await?,
        (StatusCode::OK, json!({"success":true,"path":path}),)
    );

    let (status, old_term) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=obsolete_marker"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{old_term}");
    assert_eq!(old_term["results"], json!([]));

    let (status, new_term) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=fresh_marker"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{new_term}");
    assert_eq!(new_term["results"].as_array().map(Vec::len), Some(1));
    assert_eq!(new_term["results"][0]["id"], path);
    assert_eq!(new_term["results"][0]["content"], replacement);
    assert_eq!(
        new_term["results"][0]["lineRange"],
        json!({"start":1,"end":1})
    );

    let (status, shared_term) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=shared_context"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{shared_term}");
    assert_eq!(shared_term["results"].as_array().map(Vec::len), Some(1));
    assert_eq!(shared_term["results"][0]["content"], replacement);
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_index_rejects_symlink_replacements_and_discards_stale_hits() -> TestResult
{
    use std::os::unix::fs::symlink;

    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    fixture.publish().await?;
    let path = "document.txt";
    let original = "safe_original_marker";
    let secret = "outside_secret_marker";
    let target = fixture._temp.path().join("outside-workspace.txt");
    fs::write(&target, secret)?;
    fs::write(fixture.checkout.join(path), original)?;
    let index = format!("/{KEY}/index");
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path":path,"content":original})),
            )
            .await?,
        (StatusCode::OK, json!({"success":true,"path":path}),)
    );

    fs::remove_file(fixture.checkout.join(path))?;
    symlink(&target, fixture.checkout.join(path))?;

    for term in ["safe_original_marker", "outside_secret_marker"] {
        let (status, body) = fixture
            .send(Method::GET, &format!("/{KEY}/search?query={term}"), None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["results"], json!([]), "{term}: {body}");
    }

    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path":path,"content":secret})),
            )
            .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Unsafe workspace path or file type"}),
        )
    );
    assert_eq!(fs::read_to_string(target)?, secret);
    Ok(())
}
