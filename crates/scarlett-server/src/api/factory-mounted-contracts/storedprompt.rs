use super::*;

#[tokio::test]
async fn stored_prompt_block_crud_reads_and_removes_draft_state() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let collection = "/api/stored/prompt-blocks";
    let id = "mounted-storedprompt-crud";
    let item_path = format!("{collection}/{id}");

    let (status, created) = send(
        &router,
        Method::POST,
        collection,
        Some(json!({
            "id":id,
            "name":"Mounted prompt block",
            "content":"Hello {{name}}",
            "description":"initial description"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["name"], "Mounted prompt block");
    assert_eq!(created["content"], "Hello {{name}}");
    assert_eq!(created["description"], "initial description");
    assert_eq!(created["status"], "draft");
    assert_eq!(created["hasDraft"], true);
    assert!(created["resolvedVersionId"].as_str().is_some(), "{created}");

    let (status, all) = send(&router, Method::GET, collection, None).await?;
    assert_eq!(status, StatusCode::OK, "{all}");
    let listed = all["promptBlocks"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == id))
        .ok_or("unpublished prompt missing from unfiltered list")?;
    assert_eq!(listed["content"], "Hello {{name}}");
    assert_eq!(listed["resolvedVersionId"], created["resolvedVersionId"]);
    assert_eq!(listed["hasDraft"], true);

    let (status, drafts) = send(
        &router,
        Method::GET,
        &format!("{collection}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafts}");
    let draft_items = drafts["promptBlocks"]
        .as_array()
        .ok_or("draft list missing promptBlocks")?;
    assert_eq!(drafts["total"].as_u64(), Some(draft_items.len() as u64));
    let listed = draft_items
        .iter()
        .find(|item| item["id"] == id)
        .ok_or("created prompt block missing from draft list")?;
    assert_eq!(listed["content"], "Hello {{name}}");
    assert_eq!(listed["hasDraft"], true);

    let (status, draft) = send(
        &router,
        Method::GET,
        &format!("{item_path}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["content"], "Hello {{name}}");
    assert_eq!(draft["description"], "initial description");

    let (status, updated) = send(
        &router,
        Method::PATCH,
        &item_path,
        Some(json!({"content":"Welcome {{name}}", "description":"revised description"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["id"], id);
    assert_eq!(updated["name"], "Mounted prompt block");
    assert_eq!(updated["content"], "Welcome {{name}}");
    assert_eq!(updated["description"], "revised description");
    assert_eq!(updated["status"], "draft");
    assert_eq!(updated["hasDraft"], true);

    let (status, reread) = send(
        &router,
        Method::GET,
        &format!("{item_path}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reread}");
    assert_eq!(reread["content"], "Welcome {{name}}");
    assert_eq!(reread["description"], "revised description");
    assert_eq!(reread["name"], "Mounted prompt block");

    let (status, updated_drafts) = send(
        &router,
        Method::GET,
        &format!("{collection}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated_drafts}");
    let updated_items = updated_drafts["promptBlocks"]
        .as_array()
        .ok_or("updated draft list missing promptBlocks")?;
    let updated_listed = updated_items
        .iter()
        .find(|item| item["id"] == id)
        .ok_or("updated prompt block missing from draft list")?;
    assert_eq!(updated_listed["content"], "Welcome {{name}}");
    assert_eq!(updated_listed["description"], "revised description");

    let (status, deleted) = send(&router, Method::DELETE, &item_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"success":true,"message":"Prompt block mounted-storedprompt-crud deleted successfully"})
    );

    let (status, missing) = send(
        &router,
        Method::GET,
        &format!("{item_path}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing["error"],
        "Stored prompt block with id mounted-storedprompt-crud not found"
    );

    let (status, remaining_drafts) = send(
        &router,
        Method::GET,
        &format!("{collection}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{remaining_drafts}");
    let remaining_items = remaining_drafts["promptBlocks"]
        .as_array()
        .ok_or("remaining draft list missing promptBlocks")?;
    assert!(remaining_items.iter().all(|item| item["id"] != id));
    assert_eq!(
        remaining_drafts["total"].as_u64(),
        Some(remaining_items.len() as u64)
    );
    Ok(())
}
