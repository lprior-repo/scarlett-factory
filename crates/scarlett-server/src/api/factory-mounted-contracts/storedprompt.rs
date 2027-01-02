use super::*;

#[tokio::test]
async fn stored_prompt_block_crud_reads_and_removes_draft_state() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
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
            "description":"initial description",
            "requestContextSchema":{"type":"object","properties":{"name":{"type":"string"}}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["name"], "Mounted prompt block");
    assert_eq!(created["content"], "Hello {{name}}");
    assert_eq!(created["description"], "initial description");
    assert_eq!(
        created["requestContextSchema"]["properties"]["name"]["type"],
        "string"
    );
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
    assert_eq!(
        listed["requestContextSchema"],
        created["requestContextSchema"]
    );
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
    assert_eq!(
        draft["requestContextSchema"],
        created["requestContextSchema"]
    );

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
    assert_eq!(
        reread["requestContextSchema"],
        created["requestContextSchema"]
    );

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

#[tokio::test]
async fn stored_prompt_block_list_orders_by_creation_then_id() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let collection = "/api/stored/prompt-blocks";
    for id in [
        "mounted-prompt-order-b",
        "mounted-prompt-order-a",
        "mounted-prompt-order-c",
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            collection,
            Some(json!({
                "id":id,
                "authorId":"mounted-prompt-order-author",
                "name":id,
                "content":"content"
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
    }
    let listed = async |direction: &str| -> TestResult<Vec<String>> {
        let (status, page) = send(
            &router,
            Method::GET,
            &format!("{collection}?authorId=mounted-prompt-order-author&orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D={direction}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 3);
        assert_eq!(page["page"], 0);
        assert_eq!(page["hasMore"], false);
        Ok(page["promptBlocks"]
            .as_array()
            .ok_or("ordered prompt list missing promptBlocks")?
            .iter()
            .filter_map(|block| block["id"].as_str().map(str::to_owned))
            .collect())
    };
    let [a, b, c] = ["a", "b", "c"].map(|tail| format!("mounted-prompt-order-{tail}"));
    assert_eq!(
        listed("ASC").await?,
        [b.clone(), a.clone(), c.clone()],
        "creation order, not id order"
    );
    assert_eq!(listed("DESC").await?, [c.clone(), a.clone(), b.clone()]);
    sqlx::query(
        r#"UPDATE scarlett_prompt_blocks SET "createdAt"=TIMESTAMP '2026-01-01',"createdAtZ"=TIMESTAMPTZ '2026-01-01 00:00:00+00'
           WHERE id LIKE 'mounted-prompt-order-%'"#,
    )
    .execute(&fx.pool)
    .await?;
    for direction in ["ASC", "DESC"] {
        assert_eq!(
            listed(direction).await?,
            [a.clone(), b.clone(), c.clone()],
            "ties follow the id for {direction}"
        );
    }
    Ok(())
}
