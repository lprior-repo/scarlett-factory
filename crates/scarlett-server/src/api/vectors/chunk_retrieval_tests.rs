use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn caller_supplied_vectors_retrieve_document_chunks() -> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    let router = mounted_http(&db, &pool, Some(vector_config())).await?;
    let response = request(
        &router, Method::POST, "/api/tools/chunk-document/execute",
        Some(json!({"data":{"content":"astronomy pineapple volcano","mediaType":"text/plain","maxChunkChars":10}})),
    ).await?;
    let chunks = json_body(response, StatusCode::OK).await?;
    assert_eq!(chunks["chunks"], json!(["astronomy", "pineapple", "volcano"]));
    let texts = chunks["chunks"].as_array().ok_or("document chunks missing")?;
    let candidates = [[1,0,0], [0,1,0], [0,0,1]];
    let metadata: Vec<_> = texts.iter().map(|text| json!({"text":text})).collect();
    post(&router, "create-index", json!({"indexName":"passages","dimension":3}), StatusCode::OK).await?;
    post(&router, "upsert", json!({"indexName":"passages","ids":["sky","fruit","earth"],"vectors":candidates,"metadata":metadata}), StatusCode::OK).await?;
    for ((vector, text), id) in candidates.into_iter().zip(texts).zip(["sky", "fruit", "earth"]) {
        let result = post(&router, "query", json!({"indexName":"passages","queryVector":vector,"topK":1,"includeVector":true}), StatusCode::OK).await?;
        assert_eq!(result, json!([{"id":id,"score":1,"metadata":{"text":text},"vector":vector}]));
    }
    Ok(())
}
