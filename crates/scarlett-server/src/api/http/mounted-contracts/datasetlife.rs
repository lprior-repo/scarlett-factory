use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, header},
};
use tower::ServiceExt as _;

const PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000011";

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT_ID);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

async fn seed_project(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Mounted dataset lifecycle', now(), now())",
    )
    .bind(PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn dataset_and_workflow_catalogue_share_one_project_router() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(&router, Method::POST, "/api/datasets", Some(json!({"name":"Review inputs"}))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let path = format!("/api/datasets/{}", created["id"].as_str().ok_or("missing dataset id")?);
    let (status, workflows) = send(&router, Method::GET, "/api/workflows", None).await?;
    assert_eq!(status, StatusCode::OK, "{workflows}");
    assert_eq!(workflows["code-agent-input-processor"]["name"], "code-agent-input-processor");
    let (status, dataset) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{dataset}");
    assert_eq!(dataset["name"], "Review inputs");
    Ok(())
}

#[tokio::test]
async fn mounted_dataset_create_get_and_patch_preserve_dataset_fields() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/datasets",
        Some(json!({
            "name":"Mounted Dataset",
            "description":"created through the mounted route",
            "metadata":{"origin":"route-test"},
            "inputSchema":{"type":"object"},
            "groundTruthSchema":{"type":"object"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let dataset_id = created["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .expect("created dataset response has a nonempty id");
    let path = format!("/api/datasets/{dataset_id}");
    assert_eq!(created["name"], "Mounted Dataset");
    assert_eq!(created["description"], "created through the mounted route");
    assert_eq!(created["metadata"], json!({"origin":"route-test"}));
    assert_eq!(created["inputSchema"], json!({"type":"object"}));
    assert_eq!(created["groundTruthSchema"], json!({"type":"object"}));

    let (status, fetched) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["id"], dataset_id);
    assert_eq!(fetched["name"], "Mounted Dataset");
    assert_eq!(fetched["description"], "created through the mounted route");
    assert_eq!(fetched["metadata"], json!({"origin":"route-test"}));
    assert_eq!(fetched["inputSchema"], json!({"type":"object"}));
    assert_eq!(fetched["groundTruthSchema"], json!({"type":"object"}));

    let (status, patched) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({
            "name":"Renamed Mounted Dataset",
            "metadata":{"origin":"patched-route-test","revision":2}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["id"], dataset_id);
    assert_eq!(patched["name"], "Renamed Mounted Dataset");
    assert_eq!(patched["description"], "created through the mounted route");
    assert_eq!(
        patched["metadata"],
        json!({"origin":"patched-route-test","revision":2})
    );

    let (status, fetched_after_patch) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched_after_patch}");
    assert_eq!(fetched_after_patch["id"], dataset_id);
    assert_eq!(fetched_after_patch["name"], "Renamed Mounted Dataset");
    assert_eq!(
        fetched_after_patch["description"],
        "created through the mounted route"
    );
    assert_eq!(
        fetched_after_patch["metadata"],
        json!({"origin":"patched-route-test","revision":2})
    );

    let (status, cleared) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"description":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared.get("description").is_none(), "{cleared}");
    let persisted: Option<String> =
        sqlx::query_scalar("SELECT description FROM scarlett_datasets WHERE id=$1")
            .bind(dataset_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(persisted, None);
    let (status, preserved_clear) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"name":"Renamed again"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preserved_clear}");
    assert!(preserved_clear.get("description").is_none());

    let attributes = json!({
        "inputSchema":{"type":"object","properties":{"prompt":{"type":"string"}}},
        "groundTruthSchema":{"type":"object","properties":{"answer":{"type":"string"}}},
        "requestContextSchema":{"type":"object","properties":{"region":{"type":"string"}}},
        "tags":["regression","quality"],
        "targetType":"workflow",
        "targetIds":["workflow-1","workflow-2"],
        "scorerIds":["scorer-1","scorer-2"]
    });
    let (status, patched_attributes) =
        send(&router, Method::PATCH, &path, Some(attributes.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{patched_attributes}");
    for (field, expected) in attributes.as_object().ok_or("attributes object missing")? {
        assert_eq!(patched_attributes[field], *expected, "{field}");
    }
    let (status, fetched_attributes) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched_attributes}");
    for (field, expected) in attributes.as_object().ok_or("attributes object missing")? {
        assert_eq!(fetched_attributes[field], *expected, "{field}");
    }

    let (status, cleared_attributes) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"inputSchema":null,"groundTruthSchema":null,"requestContextSchema":null,"scorerIds":null})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{cleared_attributes}");
    for field in [
        "inputSchema",
        "groundTruthSchema",
        "requestContextSchema",
        "scorerIds",
    ] {
        assert!(cleared_attributes.get(field).is_none(), "{field}");
    }
    let remaining_attributes = json!({
        "tags":["regression","quality"],
        "targetType":"workflow",
        "targetIds":["workflow-1","workflow-2"]
    });
    let cleared_fields = [
        "inputSchema",
        "groundTruthSchema",
        "requestContextSchema",
        "scorerIds",
    ];
    let (status, fetched_after_clear) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched_after_clear}");
    assert_eq!(fetched_after_clear["id"], dataset_id);
    assert_eq!(fetched_after_clear["name"], "Renamed again");
    assert!(fetched_after_clear.get("description").is_none());
    assert_eq!(
        fetched_after_clear["metadata"],
        json!({"origin":"patched-route-test","revision":2})
    );
    for field in cleared_fields {
        assert!(fetched_after_clear.get(field).is_none(), "{field}");
    }
    for (field, expected) in remaining_attributes
        .as_object()
        .ok_or("remaining attributes object missing")?
    {
        assert_eq!(fetched_after_clear[field], *expected, "{field}");
    }

    let invalid_updates = [
        ("inputSchema", json!("not-an-object")),
        ("groundTruthSchema", json!(false)),
        ("requestContextSchema", json!(["not-an-object"])),
        ("tags", json!({"not":"an-array"})),
        ("tags", json!(["valid", 7])),
        ("targetType", json!(7)),
        ("targetIds", json!("not-an-array")),
        ("scorerIds", json!({"not":"an-array"})),
    ];
    for (field, invalid_value) in invalid_updates {
        let (status, rejected) = send(
            &router,
            Method::PATCH,
            &path,
            Some(json!({(field): invalid_value})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {rejected}");
        assert_eq!(rejected["issues"][0]["field"], field);
        let (status, after_rejection) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{after_rejection}");
        assert_eq!(after_rejection["id"], dataset_id);
        assert_eq!(after_rejection["name"], "Renamed again");
        assert!(after_rejection.get("description").is_none());
        assert_eq!(
            after_rejection["metadata"],
            json!({"origin":"patched-route-test","revision":2})
        );
        for cleared_field in cleared_fields {
            assert!(
                after_rejection.get(cleared_field).is_none(),
                "{cleared_field}"
            );
        }
        for (remaining_field, expected) in remaining_attributes
            .as_object()
            .ok_or("remaining attributes object missing")?
        {
            assert_eq!(
                after_rejection[remaining_field], *expected,
                "{remaining_field}"
            );
        }
    }
    let (status, rejected_body) = send(&router, Method::PATCH, &path, Some(json!(null))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected_body}");
    assert_eq!(rejected_body["issues"][0]["field"], "body");
    let (status, after_rejected_body) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_rejected_body}");
    assert_eq!(after_rejected_body["id"], dataset_id);
    assert_eq!(after_rejected_body["name"], "Renamed again");
    assert!(after_rejected_body.get("description").is_none());
    assert_eq!(
        after_rejected_body["metadata"],
        json!({"origin":"patched-route-test","revision":2})
    );
    for cleared_field in cleared_fields {
        assert!(
            after_rejected_body.get(cleared_field).is_none(),
            "{cleared_field}"
        );
    }
    for (remaining_field, expected) in remaining_attributes
        .as_object()
        .ok_or("remaining attributes object missing")?
    {
        assert_eq!(
            after_rejected_body[remaining_field], *expected,
            "{remaining_field}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_dataset_item_and_version_lists_reflect_written_item() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let (status, dataset) = send(
        &router,
        Method::POST,
        "/api/datasets",
        Some(json!({"name":"Listing Dataset"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{dataset}");
    let dataset_id = dataset["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .expect("created dataset response has a nonempty id");
    let dataset_path = format!("/api/datasets/{dataset_id}");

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
    assert_eq!(item["datasetId"], dataset_id);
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
    assert_eq!(versions["versions"][0]["datasetId"], dataset_id);
    assert_eq!(versions["versions"][0]["version"], 1);
    Ok(())
}
