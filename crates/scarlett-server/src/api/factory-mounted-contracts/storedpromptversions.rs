use super::*;

const PROMPT_BLOCKS: &str = "/api/stored/prompt-blocks";
const PROMPT_ID: &str = "mounted-prompt-version-lifecycle";

#[tokio::test]
async fn manual_prompt_snapshot_uses_restored_draft_when_active_version_differs() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let parent = format!("{PROMPT_BLOCKS}/mounted-prompt-restored-draft-snapshot");

    let (status, created) = send(
        &router,
        Method::POST,
        PROMPT_BLOCKS,
        Some(json!({"id":"mounted-prompt-restored-draft-snapshot","name":"Snapshot prompt","content":"Active content"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let active_id = created["resolvedVersionId"]
        .as_str()
        .ok_or("prompt creation omitted its initial version id")?
        .to_owned();

    let (status, edited) = send(
        &router,
        Method::PATCH,
        &parent,
        Some(json!({"content":"Welcome {{name}}"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");
    let draft_id = edited["resolvedVersionId"]
        .as_str()
        .ok_or("prompt edit omitted its version id")?
        .to_owned();

    let (status, activated) = send(
        &router,
        Method::POST,
        &format!("{parent}/versions/{active_id}/activate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    let (status, restored) = send(
        &router,
        Method::POST,
        &format!("{parent}/versions/{draft_id}/restore"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["content"], "Welcome {{name}}");

    let (status, snapshot) = send(
        &router,
        Method::POST,
        &format!("{parent}/versions"),
        Some(json!({"changeMessage":"Snapshot restored draft"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert_eq!(snapshot["content"], "Welcome {{name}}");

    let (status, active) = send(&router, Method::GET, &parent, None).await?;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["content"], "Active content");
    assert_eq!(active["activeVersionId"], active_id);
    let (status, draft) = send(
        &router,
        Method::GET,
        &format!("{parent}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["content"], "Welcome {{name}}");
    assert_eq!(draft["resolvedVersionId"], snapshot["id"]);
    Ok(())
}

#[tokio::test]
async fn mounted_prompt_versions_create_compare_activate_restore_delete_and_persist() -> TestResult
{
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let parent = format!("{PROMPT_BLOCKS}/{PROMPT_ID}");

    let (status, created) = send(
        &router,
        Method::POST,
        PROMPT_BLOCKS,
        Some(json!({
            "id": PROMPT_ID,
            "name": "Versioned prompt",
            "description": "Initial description",
            "content": "Initial {{name}}",
            "rules": {"operator":"AND","conditions":[]}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], PROMPT_ID);
    let initial_id = created["resolvedVersionId"]
        .as_str()
        .ok_or("prompt creation omitted its initial version id")?
        .to_owned();

    let (status, edited) = send(
        &router,
        Method::PATCH,
        &parent,
        Some(json!({
            "description": "Revised description",
            "content": "Welcome {{name}}"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["content"], "Welcome {{name}}");
    let edited_id = edited["resolvedVersionId"]
        .as_str()
        .ok_or("prompt edit omitted its version id")?
        .to_owned();
    assert_ne!(initial_id, edited_id);

    let (status, manual) = send(
        &router,
        Method::POST,
        &format!("{parent}/versions"),
        Some(json!({"changeMessage":"Reviewed snapshot"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{manual}");
    assert_eq!(manual["changeMessage"], "Reviewed snapshot");
    assert_eq!(manual["content"], "Welcome {{name}}");
    let manual_id = manual["id"]
        .as_str()
        .ok_or("manual snapshot omitted its version id")?
        .to_owned();
    assert_ne!(manual_id, edited_id);

    let (status, comparison) = send(
        &router,
        Method::GET,
        &format!("{parent}/versions/compare?from={initial_id}&to={edited_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{comparison}");
    assert_eq!(comparison["fromVersion"]["id"], initial_id);
    assert_eq!(comparison["toVersion"]["id"], edited_id);
    assert_eq!(
        comparison["diffs"],
        json!([
            {"field":"description","previousValue":"Initial description","currentValue":"Revised description"},
            {"field":"content","previousValue":"Initial {{name}}","currentValue":"Welcome {{name}}"}
        ])
    );

    let (status, activated) = send(
        &router,
        Method::POST,
        &format!("{parent}/versions/{initial_id}/activate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(activated["activeVersionId"], initial_id);
    let (status, published) = send(&router, Method::GET, &parent, None).await?;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["content"], "Initial {{name}}");
    assert_eq!(published["activeVersionId"], initial_id);

    let (status, restored) = send(
        &router,
        Method::POST,
        &format!("{parent}/versions/{edited_id}/restore"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["content"], "Welcome {{name}}");
    assert_eq!(restored["changeMessage"], "Restored from version 2");
    let restored_id = restored["id"]
        .as_str()
        .ok_or("restore omitted its new version id")?
        .to_owned();
    assert_ne!(restored_id, edited_id);
    let (status, draft) = send(
        &router,
        Method::GET,
        &format!("{parent}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["content"], "Welcome {{name}}");
    assert_eq!(draft["resolvedVersionId"], restored_id);

    let (status, active_delete) = send(
        &router,
        Method::DELETE,
        &format!("{parent}/versions/{initial_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{active_delete}");
    let (status, removed) = send(
        &router,
        Method::DELETE,
        &format!("{parent}/versions/{manual_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{removed}");
    let (status, missing_deleted) = send(
        &router,
        Method::GET,
        &format!("{parent}/versions/{manual_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_deleted}");

    let reloaded_router = stored_router(&fx).await?;
    let (status, persisted) = send(
        &reloaded_router,
        Method::GET,
        &format!("{parent}/versions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{persisted}");
    assert_eq!(persisted["total"], 3);
    let persisted_ids = persisted["versions"]
        .as_array()
        .ok_or("version listing omitted versions")?
        .iter()
        .filter_map(|version| version["id"].as_str())
        .collect::<Vec<_>>();
    assert!(persisted_ids.contains(&initial_id.as_str()));
    assert!(persisted_ids.contains(&edited_id.as_str()));
    assert!(persisted_ids.contains(&restored_id.as_str()));
    assert!(!persisted_ids.contains(&manual_id.as_str()));

    for (method, path, body) in [
        (
            Method::GET,
            format!("{parent}/versions/not-a-version"),
            None,
        ),
        (
            Method::POST,
            format!("{parent}/versions/not-a-version/activate"),
            None,
        ),
        (
            Method::POST,
            format!("{parent}/versions/not-a-version/restore"),
            None,
        ),
        (
            Method::DELETE,
            format!("{parent}/versions/not-a-version"),
            None,
        ),
        (
            Method::GET,
            format!("{parent}/versions/compare?from=not-a-version&to={initial_id}"),
            None,
        ),
        (
            Method::GET,
            format!("{PROMPT_BLOCKS}/missing-prompt/versions"),
            None,
        ),
        (
            Method::POST,
            format!("{PROMPT_BLOCKS}/missing-prompt/versions"),
            Some(json!({"changeMessage":"should not persist"})),
        ),
    ] {
        let (status, result) = send(&reloaded_router, method.clone(), &path, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {result}");
    }
    Ok(())
}
