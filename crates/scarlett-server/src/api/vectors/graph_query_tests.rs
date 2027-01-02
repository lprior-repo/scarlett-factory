use super::*;

async fn seed_chunks(router: &Router, project: &str, ids: Value, vectors: Value, metadata: Value) -> Result<(), Box<dyn Error>> {
    post_as(router, "upsert", project, json!({"indexName":"chunks","ids":ids,"vectors":vectors,"metadata":metadata}), StatusCode::OK).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn graph_query_follows_links_with_provenance_and_project_isolation() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    for project in [PROJECT_A, PROJECT_B] {
        post_as(&router, "create-index", project, json!({"indexName":"chunks","dimension":2}), StatusCode::OK).await?;
    }
    seed_chunks(&router, PROJECT_A, json!(["seed","neighbor","second","filtered"]), json!([[1,0],[0,1],[0,1],[0,1]]), json!([
        {"documentId":"a","linkedChunkIds":["neighbor","missing","foreign","filtered"]},
        {"documentId":"b","linkedChunkIds":["seed","second"]},
        {"documentId":"c","linkedChunkIds":["neighbor"]},
        {"documentId":"d","private":true}
    ])).await?;
    seed_chunks(&router, PROJECT_B, json!(["foreign"]), json!([[1,0]]), json!([{"documentId":"foreign"}])).await?;
    for depth in [1, 2] {
        let result = post(&router, "query", json!({"indexName":"chunks","queryVector":[1,0],"topK":1,
            "graph":{"depth":depth,"maxNeighbors":4},"filter":{"private":{"$exists":false}}}), StatusCode::OK).await?;
        let rows = result.as_array().ok_or("expected graph results")?;
        let expected = [("seed","a"), ("neighbor","b"), ("second","c")];
        assert_eq!(rows.len(), depth + 1, "{result}");
        for (hop, (row, (id, document))) in rows.iter().zip(expected).enumerate() {
            assert_eq!(row["id"], id);
            assert_eq!(row["metadata"]["documentId"], document);
            assert_eq!(row["graphDepth"], hop);
            assert_eq!(row["seedId"], "seed");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn registered_scorer_reorders_vector_candidates_before_top_k() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    post(&router, "create-index", json!({"indexName":"chunks","dimension":2}), StatusCode::OK).await?;
    seed_chunks(&router, PROJECT_A, json!(["near","relevant"]), json!([[1,0],[0,1]]),
        json!([{"text":"wild river trout"},{"text":"night sky"}])).await?;
    let mut query = json!({"indexName":"chunks","queryVector":[1,0],"topK":1});
    let plain = post(&router, "query", query.clone(), StatusCode::OK).await?;
    assert_eq!(plain[0]["id"], "near");
    query["rerank"] = json!({"scorer":"content-similarity","query":"night sky","candidates":2});
    let ranked = post(&router, "query", query, StatusCode::OK).await?;
    assert_eq!(ranked.as_array().map(Vec::len), Some(1));
    assert_eq!(ranked[0]["id"], "relevant");
    assert_eq!(ranked[0]["rerankScore"].as_f64(), Some(1.0));
    Ok(())
}
