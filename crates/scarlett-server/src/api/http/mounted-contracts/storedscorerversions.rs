use super::*;

#[tokio::test]
async fn mounted_scorer_versions_create_compare_activate_restore_and_delete() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let scorer_id = "mounted-versioned-scorer";
    let base_config = json!({
        "name": "Mounted Versioned Scorer",
        "type": "llm-judge",
        "instructions": "Judge answer quality fairly.",
        "scoreRange": {"min": 0, "max": 1}
    });
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/scorers",
        Some(json!({"id":scorer_id,"name":base_config["name"],"type":base_config["type"],"instructions":base_config["instructions"],"scoreRange":base_config["scoreRange"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], scorer_id);
    assert_eq!(created["instructions"], base_config["instructions"]);

    let versions_path = format!("/api/stored/scorers/{scorer_id}/versions");
    let (status, listed) = send(&router, Method::GET, &versions_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let initial = listed["versions"][0].clone();
    assert_eq!(listed["total"], 1);
    assert_eq!(initial["versionNumber"], 1);
    assert_eq!(initial["instructions"], base_config["instructions"]);
    assert_eq!(initial["changeMessage"], "Initial version");
    let initial_id = initial["id"].as_str().ok_or("initial version has no id")?;

    let edited_instructions = "Compare evidence, then explain the score.";
    let edited_range = json!({"min": 1, "max": 5});
    let (status, edited) = send(
        &router,
        Method::PATCH,
        &format!("/api/stored/scorers/{scorer_id}"),
        Some(json!({"instructions":edited_instructions,"scoreRange":edited_range})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["instructions"], edited_instructions);
    let (status, listed) = send(&router, Method::GET, &versions_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 2);
    let edited_version = listed["versions"][0].clone();
    assert_eq!(edited_version["versionNumber"], 2);
    assert_eq!(edited_version["instructions"], edited_instructions);
    assert_eq!(edited_version["scoreRange"], edited_range);
    let edited_id = edited_version["id"]
        .as_str()
        .ok_or("edited version has no id")?;

    let (status, ascending_versions) = send(
        &router,
        Method::GET,
        &format!("{versions_path}?orderBy%5Bfield%5D=versionNumber&orderBy%5Bdirection%5D=ASC"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ascending_versions}");
    assert_eq!(ascending_versions["versions"][0]["versionNumber"], 1);
    assert_eq!(ascending_versions["versions"][1]["versionNumber"], 2);
    let (status, initial_date_order) = send(
        &router,
        Method::GET,
        &format!("{versions_path}?orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{initial_date_order}");
    let (status, invalid_order) = send(
        &router,
        Method::GET,
        &format!("{versions_path}?orderBy%5Bfield%5D=updatedAt"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_order}");
    let (status, date_ordered) = send(
        &router,
        Method::GET,
        &format!("{versions_path}?orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{date_ordered}");
    sqlx::query(
        r#"UPDATE scarlett_scorer_definition_versions SET "createdAtZ" = CASE id WHEN $1 THEN TIMESTAMPTZ '2000-01-02 00:00:00+00' WHEN $2 THEN TIMESTAMPTZ '2000-01-01 00:00:00+00' END WHERE id IN ($1, $2)"#,
    )
    .bind(initial_id)
    .bind(edited_id)
    .execute(&fx.pool)
    .await?;
    let (status, date_ordered) = send(
        &router,
        Method::GET,
        &format!("{versions_path}?orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{date_ordered}");
    assert_eq!(date_ordered["versions"][0]["versionNumber"], 2);
    assert_eq!(date_ordered["versions"][1]["versionNumber"], 1);
    let (status, second_page) = send(
        &router,
        Method::GET,
        &format!("{versions_path}?orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC&page=1&perPage=1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_page}");
    assert_eq!(second_page["total"], 2);
    assert_eq!(second_page["page"], 1);
    assert_eq!(second_page["perPage"], 1);
    assert_eq!(second_page["hasMore"], false);
    assert_eq!(second_page["versions"][0]["versionNumber"], 1);
    let (status, explicit_snapshot) = send(
        &router,
        Method::POST,
        &versions_path,
        Some(json!({"changeMessage":"Explicit mounted snapshot"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{explicit_snapshot}");
    assert_eq!(explicit_snapshot["versionNumber"], 3);
    assert_eq!(explicit_snapshot["instructions"], edited_instructions);
    assert_eq!(
        explicit_snapshot["changeMessage"],
        "Explicit mounted snapshot"
    );

    let (status, comparison) = send(
        &router,
        Method::GET,
        &format!("{versions_path}/compare?from={initial_id}&to={edited_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{comparison}");
    assert_eq!(comparison["fromVersion"]["id"], initial_id);
    assert_eq!(comparison["toVersion"]["id"], edited_id);
    let diffs = comparison["diffs"]
        .as_array()
        .ok_or("comparison diffs is not an array")?;
    assert_eq!(diffs.len(), 2);
    assert!(diffs.iter().any(|diff| {
        diff["field"] == "instructions"
            && diff["previousValue"] == base_config["instructions"]
            && diff["currentValue"] == edited_instructions
    }));
    assert!(diffs.iter().any(|diff| {
        diff["field"] == "scoreRange"
            && diff["previousValue"] == base_config["scoreRange"]
            && diff["currentValue"] == edited_range
    }));

    let activate_initial_path =
        format!("/api/stored/scorers/{scorer_id}/versions/{initial_id}/activate");
    let (status, activated) = send(
        &router,
        Method::POST,
        &activate_initial_path,
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(activated["activeVersionId"], initial_id);
    let (status, published) = send(
        &router,
        Method::GET,
        &format!("/api/stored/scorers/{scorer_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["status"], "published");
    assert_eq!(published["activeVersionId"], initial_id);
    assert_eq!(published["resolvedVersionId"], initial_id);
    assert_eq!(published["instructions"], base_config["instructions"]);
    assert_eq!(published["scoreRange"], base_config["scoreRange"]);

    let (status, draft_view) = send(
        &router,
        Method::GET,
        &format!("/api/stored/scorers/{scorer_id}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft_view}");
    assert_eq!(draft_view["resolvedVersionId"], explicit_snapshot["id"]);
    assert_eq!(draft_view["instructions"], edited_instructions);
    assert_eq!(draft_view["scoreRange"], edited_range);

    let (status, active_delete) = send(
        &router,
        Method::DELETE,
        &format!("{versions_path}/{initial_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{active_delete}");
    assert_eq!(
        active_delete["error"],
        "Cannot delete the active version. Activate a different version first."
    );
    let (status, still_active) = send(
        &router,
        Method::GET,
        &format!("{versions_path}/{initial_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{still_active}");
    assert_eq!(still_active["id"], initial_id);
    assert_eq!(still_active["instructions"], base_config["instructions"]);
    assert_eq!(still_active["scoreRange"], base_config["scoreRange"]);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("{versions_path}/{edited_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert!(deleted["success"].as_bool().unwrap_or(false));
    let (status, missing_edited) = send(
        &router,
        Method::GET,
        &format!("{versions_path}/{edited_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_edited}");
    let (status, after_delete) = send(&router, Method::GET, &versions_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_delete}");
    assert_eq!(after_delete["total"], 2);

    let (status, restored) = send(
        &router,
        Method::POST,
        &format!("{versions_path}/{initial_id}/restore"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["versionNumber"], 4);
    assert_eq!(restored["changeMessage"], "Restored from version 1");
    assert_eq!(restored["instructions"], base_config["instructions"]);
    assert_eq!(restored["scoreRange"], base_config["scoreRange"]);
    let (status, draft_view) = send(
        &router,
        Method::GET,
        &format!("/api/stored/scorers/{scorer_id}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft_view}");
    assert_eq!(draft_view["resolvedVersionId"], restored["id"]);
    assert_eq!(draft_view["instructions"], base_config["instructions"]);
    assert_eq!(draft_view["scoreRange"], base_config["scoreRange"]);

    let restored_id = restored["id"]
        .as_str()
        .ok_or("restored version has no id")?;
    let (status, activated_restored) = send(
        &router,
        Method::POST,
        &format!("{versions_path}/{restored_id}/activate"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated_restored}");
    assert_eq!(activated_restored["activeVersionId"], restored_id);
    let (status, final_published) = send(
        &router,
        Method::GET,
        &format!("/api/stored/scorers/{scorer_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{final_published}");
    assert_eq!(final_published["activeVersionId"], restored_id);
    assert_eq!(final_published["resolvedVersionId"], restored_id);
    assert_eq!(final_published["instructions"], base_config["instructions"]);
    assert_eq!(final_published["scoreRange"], base_config["scoreRange"]);
    Ok(())
}
