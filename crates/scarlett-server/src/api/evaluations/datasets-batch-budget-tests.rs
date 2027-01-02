use super::*;

const LIMIT_ERROR: &str = "Dataset item response exceeds the byte limit";

async fn batch(router: &Router, items: Vec<Value>) -> Result<(StatusCode, Value), Box<dyn Error>> {
    dataset_request(router, Method::POST, "/batch", json!({"items":items})).await
}

#[tokio::test]
async fn interleaved_duplicate_projections_keep_order_and_multiplicity()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let old = json!({"externalId":"old","input":{"prompt":"before edit"}});
    let (status, seeded) = batch(&router, vec![old]).await?;
    assert_eq!(status, StatusCode::OK, "{seeded}");
    let id = seeded["items"][0]["id"].as_str().ok_or("missing item id")?;
    let edited = json!({"prompt":"after edit"});
    let (status, _) = dataset_request(
        &router,
        Method::PATCH,
        &format!("/{id}"),
        json!({"input":edited}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let replay = json!({"externalId":"old","input":edited});
    let fresh = json!({"externalId":"new","input":"fresh","requestContext":{
        "user":{"id":"explicit dataset data"},"factoryInteractive":false
    }});
    let items = vec![fresh.clone(), replay.clone(), fresh.clone(), replay];
    let (status, first) = batch(&router, items.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["count"], 4);
    let projections = first["items"].as_array().ok_or("missing batch items")?;
    assert_eq!(projections.len(), 4);
    assert_eq!(projections[0]["externalId"], "new");
    assert_eq!(projections[0]["requestContext"], fresh["requestContext"]);
    assert_eq!(projections[1]["id"], id);
    assert_eq!(projections[1]["input"], edited);
    assert_eq!(projections[1]["datasetVersion"], 2);
    assert_eq!(projections[0], projections[2]);
    assert_eq!(projections[1], projections[3]);
    assert_eq!(batch(&router, items).await?, (StatusCode::OK, first));
    assert_eq!(counts(&pool).await?, (3, 3, 3));
    Ok(())
}

#[tokio::test]
async fn edited_current_projection_admits_one_copy_but_rejects_an_over_budget_batch()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let (status, seeded) = batch(&router, vec![json!({"externalId":"old","input":1})]).await?;
    assert_eq!(status, StatusCode::OK);
    let id = seeded["items"][0]["id"].as_str().ok_or("missing item id")?;
    sqlx::query(r#"UPDATE scarlett_dataset_items SET "projectId"=repeat('é', $1) WHERE id=$2"#)
        .bind(i32::try_from(ITEM_RESPONSE_LIMIT / 4 - 4096)?)
        .bind(id)
        .execute(&pool)
        .await?;
    let before = json!({"externalId":"old","input":1});
    let (status, two) = batch(&router, vec![before.clone(), before]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(two["count"], 2);
    drop(two);

    let metadata = json!({"extra":"x".repeat(12_288)});
    let (status, _) = dataset_request(
        &router,
        Method::PATCH,
        &format!("/{id}"),
        json!({"input":2,"metadata":metadata}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let replay = json!({"externalId":"old","input":2,"metadata":metadata});
    let limit = (StatusCode::PAYLOAD_TOO_LARGE, json!({"error":LIMIT_ERROR}));
    assert_eq!(
        batch(&router, vec![replay.clone(), replay.clone()]).await?,
        limit
    );
    let fresh = json!({"externalId":"fresh","input":3});
    assert_eq!(
        batch(&router, vec![replay.clone(), fresh, replay.clone()]).await?,
        limit
    );
    assert_eq!(counts(&pool).await?, (2, 2, 2));
    let (status, replayed) = batch(&router, vec![replay]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replayed["items"][0]["id"], id);
    assert_eq!(replayed["items"][0]["input"], 2);
    assert_eq!(replayed["items"][0]["metadata"], metadata);
    assert_eq!(replayed["items"][0]["datasetVersion"], 2);
    assert_eq!(counts(&pool).await?, (2, 2, 2));
    Ok(())
}

#[tokio::test]
async fn indeliverable_staged_duplicate_rolls_back_every_insert_and_version_bump()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    let inflation = ITEM_RESPONSE_LIMIT / 3;
    sqlx::query(&format!(
        "CREATE FUNCTION inflate_dataset_item_project() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.\"projectId\"=repeat('x',{inflation}); RETURN NEW; END $$"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER inflate_dataset_item_project BEFORE INSERT ON scarlett_dataset_items FOR EACH ROW EXECUTE FUNCTION inflate_dataset_item_project()",
    )
    .execute(&pool)
    .await?;
    let first = json!({"externalId":"first","input":1});
    let duplicate = json!({"externalId":"duplicate","input":2});
    assert_eq!(
        batch(
            &router,
            vec![first.clone(), duplicate.clone(), duplicate.clone()]
        )
        .await?,
        (StatusCode::PAYLOAD_TOO_LARGE, json!({"error":LIMIT_ERROR}))
    );
    assert_eq!(counts(&pool).await?, (0, 0, 0));
    sqlx::query("DROP TRIGGER inflate_dataset_item_project ON scarlett_dataset_items")
        .execute(&pool)
        .await?;
    let (status, after) = batch(&router, vec![first, duplicate]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["items"][0]["externalId"], "first");
    assert_eq!(after["items"][1]["externalId"], "duplicate");
    assert_eq!(counts(&pool).await?, (1, 2, 1));
    Ok(())
}

#[tokio::test]
async fn current_projection_transfer_suppresses_the_entire_over_budget_payload()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = idempotency_fixture(&db).await?;
    sqlx::query(
        r#"INSERT INTO scarlett_dataset_items (id,"datasetId","datasetVersion","externalId",
            "projectId",input,"createdAt","updatedAt")
        SELECT ext,'ds',1,ext,repeat('x',$1),'1'::jsonb,now(),now()
        FROM unnest(ARRAY['one','two']) AS ext"#,
    )
    .bind(i32::try_from(ITEM_RESPONSE_LIMIT / 2)?)
    .execute(&pool)
    .await?;
    let mut connection = pool.acquire().await?;
    let groups =
        fetch_identity_history(&mut connection, "ds", &["one".to_owned(), "two".to_owned()])
            .await?;
    assert_eq!(groups.len(), 2);
    assert!(
        groups
            .iter()
            .all(|group| !group.projections_fit && group.current_projection.is_none())
    );
    let (status, body) = batch(
        &router,
        vec![
            json!({"externalId":"one","input":1}),
            json!({"externalId":"two","input":1}),
        ],
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::PAYLOAD_TOO_LARGE, json!({"error":LIMIT_ERROR}))
    );
    assert_eq!(counts(&pool).await?, (0, 2, 0));
    Ok(())
}
