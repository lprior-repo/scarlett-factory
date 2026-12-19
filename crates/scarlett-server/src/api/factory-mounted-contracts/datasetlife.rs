use super::*;

#[tokio::test]
async fn mounted_dataset_create_get_and_patch_preserve_dataset_fields() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/datasets/mounted-dataset-life";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/datasets",
        Some(json!({
            "id":"mounted-dataset-life",
            "name":"Mounted Dataset",
            "description":"created through the mounted route",
            "metadata":{"origin":"route-test"},
            "inputSchema":{"type":"object"},
            "groundTruthSchema":{"type":"object"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "mounted-dataset-life");
    assert_eq!(created["name"], "Mounted Dataset");
    assert_eq!(created["description"], "created through the mounted route");
    assert_eq!(created["metadata"], json!({"origin":"route-test"}));
    assert_eq!(created["inputSchema"], json!({"type":"object"}));

    let (status, fetched) = send(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["id"], "mounted-dataset-life");
    assert_eq!(fetched["name"], "Mounted Dataset");
    assert_eq!(fetched["metadata"], json!({"origin":"route-test"}));

    let (status, patched) = send(
        &router,
        Method::PATCH,
        path,
        Some(json!({
            "name":"Renamed Mounted Dataset",
            "metadata":{"origin":"patched-route-test","revision":2}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["id"], "mounted-dataset-life");
    assert_eq!(patched["name"], "Renamed Mounted Dataset");
    assert_eq!(patched["description"], "created through the mounted route");
    assert_eq!(
        patched["metadata"],
        json!({"origin":"patched-route-test","revision":2})
    );

    let (status, fetched_after_patch) = send(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched_after_patch}");
    assert_eq!(fetched_after_patch["name"], "Renamed Mounted Dataset");
    assert_eq!(
        fetched_after_patch["metadata"],
        json!({"origin":"patched-route-test","revision":2})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_dataset_item_and_version_lists_reflect_written_item() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let dataset_path = "/api/datasets/mounted-dataset-listing";

    let (status, dataset) = send(
        &router,
        Method::POST,
        "/api/datasets",
        Some(json!({"id":"mounted-dataset-listing","name":"Listing Dataset"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{dataset}");
    let (status, item) = send(
        &router,
        Method::POST,
        &format!("{dataset_path}/items"),
        Some(json!({
            "externalId":"mounted-item-1",
            "input":{"prompt":"mounted prompt"},
            "groundTruth":{"answer":"mounted answer"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{item}");
    assert_eq!(item["datasetId"], "mounted-dataset-listing");
    assert_eq!(item["datasetVersion"], 1);
    assert_eq!(item["externalId"], "mounted-item-1");
    assert_eq!(item["input"], json!({"prompt":"mounted prompt"}));

    let (status, listing) = send(
        &router,
        Method::GET,
        &format!("{dataset_path}/items?perPage=1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["pagination"]["total"], 1);
    assert_eq!(listing["pagination"]["page"], 0);
    assert_eq!(listing["pagination"]["perPage"], 1);
    assert_eq!(listing["pagination"]["hasMore"], false);
    assert_eq!(listing["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(listing["items"][0]["id"], item["id"]);
    assert_eq!(listing["items"][0]["externalId"], "mounted-item-1");
    assert_eq!(
        listing["items"][0]["input"],
        json!({"prompt":"mounted prompt"})
    );
    assert_eq!(
        listing["items"][0]["groundTruth"],
        json!({"answer":"mounted answer"})
    );

    let (status, versions) = send(
        &router,
        Method::GET,
        &format!("{dataset_path}/versions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{versions}");
    assert_eq!(versions["pagination"]["total"], 1);
    assert_eq!(versions["pagination"]["hasMore"], false);
    assert_eq!(versions["versions"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        versions["versions"][0]["datasetId"],
        "mounted-dataset-listing"
    );
    assert_eq!(versions["versions"][0]["version"], 1);
    Ok(())
}
