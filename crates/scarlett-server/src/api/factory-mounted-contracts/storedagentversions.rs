use super::*;

async fn create_agent(router: &Router, id: &str, instructions: &str) -> TestResult<Value> {
    let (status, agent) = send(
        router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id,
            "name":id,
            "instructions":instructions,
            "model":{"provider":"openai","name":"gpt-4o-mini"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    Ok(agent)
}

#[tokio::test]
async fn stored_agent_version_compare_activate_restore_and_delete() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let created = create_agent(&router, "version-lifecycle", "initial instructions").await?;
    let first = created["activeVersionId"]
        .as_str()
        .ok_or("created agent did not expose active version")?
        .to_owned();

    let (status, changed) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/version-lifecycle",
        Some(json!({
            "instructions":"revised instructions",
            "name":"Revised name",
            "changeMessage":"revise instructions"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let second = changed["resolvedVersionId"]
        .as_str()
        .ok_or("patch did not expose revised version")?
        .to_owned();
    assert_ne!(first, second);

    let (status, invalid_patch) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/version-lifecycle",
        Some(json!({"description":"must not persist","changeMessage":false})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_patch}");
    let (status, after_invalid_patch) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_invalid_patch}");
    assert_eq!(after_invalid_patch["name"], "Revised name");
    assert_eq!(after_invalid_patch["description"], Value::Null);
    assert_eq!(after_invalid_patch["resolvedVersionId"], second);

    let (status, trimmed_patch) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/version-lifecycle",
        Some(json!({"changeMessage":"  reviewed  ","description":"Updated description"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{trimmed_patch}");
    let trimmed_version_id = trimmed_patch["resolvedVersionId"]
        .as_str()
        .ok_or("trimmed patch did not create a version")?
        .to_owned();
    let (status, listed_versions) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle/versions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed_versions}");
    let trimmed_version = listed_versions["versions"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == trimmed_version_id))
        .ok_or("trimmed patch version is missing")?;
    assert_eq!(trimmed_version["changeMessage"], "reviewed");
    let (status, trimmed_version_get) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-lifecycle/versions/{trimmed_version_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{trimmed_version_get}");
    assert_eq!(trimmed_version_get["changeMessage"], "reviewed");
    let (status, comparison) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-lifecycle/versions/compare?from={first}&to={second}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{comparison}");
    assert_eq!(
        comparison["diffs"],
        json!([
            {"field":"name","previousValue":"version-lifecycle","currentValue":"Revised name"},
            {"field":"instructions","previousValue":"initial instructions","currentValue":"revised instructions"}
        ]),
    );
    assert_eq!(comparison["fromVersion"]["id"], first);
    assert_eq!(comparison["toVersion"]["id"], second);
    assert_eq!(comparison["toVersion"]["name"], "Revised name");

    let (status, activation) = send(
        &router,
        Method::POST,
        &format!("/api/stored/agents/version-lifecycle/versions/{second}/activate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activation}");
    assert_eq!(activation["activeVersionId"], second);
    let (status, active) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["activeVersionId"], second);
    assert_eq!(active["name"], "Revised name");
    assert_eq!(active["instructions"], "revised instructions");

    let (status, restored) = send(
        &router,
        Method::POST,
        &format!("/api/stored/agents/version-lifecycle/versions/{first}/restore"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["versionNumber"], 4);
    assert_eq!(restored["instructions"], "initial instructions");
    assert_eq!(
        restored["changedFields"],
        json!(["name", "description", "instructions"])
    );
    assert_eq!(restored["changeMessage"], "Restored from version 1");
    let (status, restored_history) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle/versions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored_history}");
    let persisted_restore = restored_history["versions"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == restored["id"]))
        .ok_or("restored version was not persisted in version history")?;
    assert_eq!(
        persisted_restore["changedFields"],
        restored["changedFields"]
    );
    let restored_id = restored["id"]
        .as_str()
        .ok_or("restore did not return the new version id")?
        .to_owned();
    let (status, unchanged_active) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_active}");
    assert_eq!(unchanged_active["activeVersionId"], second);
    assert_eq!(unchanged_active["instructions"], "revised instructions");
    let (status, draft) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["resolvedVersionId"], restored_id);
    assert_eq!(draft["instructions"], "initial instructions");

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/api/stored/agents/version-lifecycle/versions/{restored_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    let (status, missing) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-lifecycle/versions/{restored_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing["error"],
        format!("Version with id {restored_id} not found")
    );

    let (status, unchanged_compare) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-lifecycle/versions/compare?from={first}&to={first}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_compare}");
    assert_eq!(unchanged_compare["diffs"], json!([]));
    let (status, active_delete) = send(
        &router,
        Method::DELETE,
        &format!("/api/stored/agents/version-lifecycle/versions/{second}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        active_delete["error"],
        "Cannot delete the active version. Activate a different version first."
    );
    let versions = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-lifecycle/versions",
        None,
    )
    .await?;
    assert_eq!(versions.0, StatusCode::OK);
    assert_eq!(versions.1["total"], 3);
    assert_eq!(versions.1["versions"][0]["id"], trimmed_version_id);
    Ok(())
}

#[tokio::test]
async fn stored_agent_version_errors_preserve_versions_and_activation() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let created = create_agent(&router, "version-errors", "owned instructions").await?;
    let active_id = created["activeVersionId"]
        .as_str()
        .ok_or("created agent did not expose active version")?
        .to_owned();
    let foreign = create_agent(&router, "other-version-owner", "other instructions").await?;
    let foreign_id = foreign["activeVersionId"]
        .as_str()
        .ok_or("second agent did not expose active version")?
        .to_owned();

    let (status, duplicate_query) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-errors/versions/compare?from={active_id}&from=ignored&to={active_id}&to=ignored"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{duplicate_query}");
    assert_eq!(duplicate_query["fromVersion"]["id"], active_id);
    assert_eq!(duplicate_query["toVersion"]["id"], active_id);
    assert!(
        duplicate_query["diffs"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );

    let (status, invalid_empty_from) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-errors/versions/compare?from=&to={active_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_empty_from}");
    let (status, invalid_query) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-errors/versions/compare?from={active_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_query["error"], "Invalid query parameters");
    let (status, invalid_empty_query) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-errors/versions/compare?from={active_id}&to="),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_empty_query}");
    let (status, foreign_comparison) = send(
        &router,
        Method::GET,
        &format!(
            "/api/stored/agents/version-errors/versions/compare?from={active_id}&to={foreign_id}"
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        foreign_comparison["error"],
        format!("Version with id {foreign_id} not found for agent version-errors")
    );
    let (status, foreign_from_compare) = send(
        &router,
        Method::GET,
        &format!(
            "/api/stored/agents/version-errors/versions/compare?from={foreign_id}&to={active_id}"
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_from_compare}");
    assert_eq!(
        foreign_from_compare["error"],
        format!("Version with id {foreign_id} not found for agent version-errors")
    );
    let (status, foreign_version) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/version-errors/versions/{foreign_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        foreign_version["error"],
        format!("Version with id {foreign_id} not found for agent version-errors")
    );

    let (status, wrong_type_after_validation) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!({"changeMessage":true})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{wrong_type_after_validation}"
    );
    assert_eq!(
        wrong_type_after_validation["issues"][0]["field"],
        "changeMessage"
    );
    let (status, invalid_body_type) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!(false)),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_body_type}");
    assert_eq!(invalid_body_type["error"], "Invalid request body");
    assert_eq!(invalid_body_type["issues"][0]["field"], "root");
    let (status, oversized_create) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!({"changeMessage":"x".repeat(501)})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{oversized_create}");
    let (status, oversized_patch) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/version-errors",
        Some(json!({"changeMessage":"x".repeat(501)})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{oversized_patch}");
    assert_eq!(oversized_patch["error"], "Invalid request body");

    let (status, array_create) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!([])),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{array_create}");
    assert_eq!(
        array_create["issues"][0]["message"],
        "Invalid input: expected object, received array"
    );
    let (status, non_object_create) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!("invalid body")),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{non_object_create}");
    assert_eq!(non_object_create["issues"][0]["field"], "root");
    assert_eq!(non_object_create["error"], "Invalid request body");

    let (status, non_bmp_message) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!({"changeMessage":"😀".repeat(251)})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{non_bmp_message}");
    let (status, after_rejection) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-errors/versions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_rejection}");
    assert_eq!(after_rejection["total"], 1);

    let (status, codepoint_boundary) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!({"changeMessage":"😀".repeat(250)})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{codepoint_boundary}");
    assert_eq!(codepoint_boundary["changeMessage"], "😀".repeat(250));
    let (status, whitespace_oversized) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!({"changeMessage":format!(" {}", "x".repeat(500))})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{whitespace_oversized}");
    let (status, after_whitespace_rejection) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-errors/versions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_whitespace_rejection}");
    assert_eq!(after_whitespace_rejection["total"], 2);

    let (status, boundary_patch) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/version-errors",
        Some(json!({"changeMessage":format!(" {} ", "x".repeat(500))})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{boundary_patch}");
    assert_eq!(
        boundary_patch["resolvedVersionId"],
        codepoint_boundary["id"]
    );
    let (status, trimmed_patch_oversized) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/version-errors",
        Some(json!({"changeMessage":format!(" {} ", "x".repeat(501))})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{trimmed_patch_oversized}");
    let (status, after_trimmed_patch_rejection) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-errors/versions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_trimmed_patch_rejection}");
    assert_eq!(after_trimmed_patch_rejection["total"], 2);
    let (status, trimmed_create_nonobject) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!([])),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{trimmed_create_nonobject}"
    );
    assert_eq!(
        trimmed_create_nonobject["issues"][0]["message"],
        "Invalid input: expected object, received array"
    );
    let (status, trimmed_create) = send(
        &router,
        Method::POST,
        "/api/stored/agents/version-errors/versions",
        Some(json!({"changeMessage":"  "})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{trimmed_create}");
    assert_eq!(trimmed_create["changeMessage"], "  ");

    for (method, path) in [
        (
            Method::POST,
            "/api/stored/agents/version-errors/versions/no-such-version/activate",
        ),
        (
            Method::POST,
            "/api/stored/agents/version-errors/versions/no-such-version/restore",
        ),
        (
            Method::DELETE,
            "/api/stored/agents/version-errors/versions/no-such-version",
        ),
    ] {
        let (status, error) = send(&router, method, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
        assert_eq!(error["error"], "Version with id no-such-version not found");
    }
    let (status, agent) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-errors",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    assert_eq!(agent["activeVersionId"], active_id);
    assert_eq!(agent["instructions"], "owned instructions");
    let (status, versions) = send(
        &router,
        Method::GET,
        "/api/stored/agents/version-errors/versions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{versions}");
    assert_eq!(versions["total"], 3);
    assert_eq!(versions["versions"][0]["id"], trimmed_create["id"]);
    assert_eq!(versions["versions"][1]["id"], codepoint_boundary["id"]);
    assert_eq!(versions["versions"][2]["id"], active_id);
    Ok(())
}
