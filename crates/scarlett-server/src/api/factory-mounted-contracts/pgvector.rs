use super::*;

const VECTOR_NAME: &str = "mounted-pgvector-store";
const INDEX_NAME: &str = "mounted-embeddings";

#[tokio::test]
async fn vector_index_description_route_reaches_the_configured_store_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        &format!("/api/vector/{VECTOR_NAME}/indexes/{INDEX_NAME}"),
        None,
    )
    .await?;

    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body,
        json!({"error": format!("Vector with name {VECTOR_NAME} not found")})
    );
    Ok(())
}

#[tokio::test]
async fn vector_query_route_validates_query_payload_before_store_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = format!("/api/vector/{VECTOR_NAME}/query");

    let (status, extra) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"indexName":INDEX_NAME,"queryVector":[1.0,0.0],"unexpected":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}");

    let (status, invalid) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"indexName":INDEX_NAME,"queryVector":["not-a-number"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(
        invalid,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"queryVector.0","message":"Invalid input: expected number, received string"}]
        })
    );

    let (status, empty_index) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"indexName":"","queryVector":[1.0,0.0],"topK":2})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{empty_index}");
    assert_eq!(
        empty_index,
        json!({"error":"Invalid request query. indexName and queryVector array are required."})
    );

    let (status, absent_store) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"indexName":INDEX_NAME,"queryVector":[1.0,0.0],"topK":2})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{absent_store}");
    assert_eq!(
        absent_store,
        json!({"error":format!("Vector with name {VECTOR_NAME} not found")})
    );
    Ok(())
}

#[tokio::test]
async fn vector_upsert_route_validates_vectors_before_store_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = format!("/api/vector/{VECTOR_NAME}/upsert");

    let (status, invalid) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"indexName":INDEX_NAME,"vectors":[["not-a-number"]]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(
        invalid,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"vectors.0.0","message":"Invalid input: expected number, received string"}]
        })
    );

    let (status, absent_store) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"indexName":INDEX_NAME,"ids":["mounted-vector"],"vectors":[[1.0,0.0]]})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{absent_store}");
    assert_eq!(
        absent_store,
        json!({"error":format!("Vector with name {VECTOR_NAME} not found")})
    );
    Ok(())
}
