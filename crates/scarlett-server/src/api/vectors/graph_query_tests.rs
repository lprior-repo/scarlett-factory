use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn registered_retrieval_tools_return_scoped_vectors_and_graph_neighbors() -> Result<(), Box<dyn Error>> {
    let (router, _db) = build_router(true).await?;
    for project in [PROJECT_A, PROJECT_B] {
        post_as(&router, "create-index", project, json!({"indexName":"chunks","dimension":2}), StatusCode::OK).await?;
    }
    seed_chunks(&router, PROJECT_A, json!(["seed","neighbor"]), json!([[1,0],[0,1]]), json!([{"linkedChunkIds":["neighbor","foreign"]},{}])).await?;
    seed_chunks(&router, PROJECT_B, json!(["foreign"]), json!([[1,0]]), json!([{}])).await?;
    for (tool, graph) in [("query-vectors", false), ("retrieve-graph", true)] {
        let mut data = json!({"indexName":"chunks","queryVector":[1,0],"topK":1});
        if graph { data["graph"] = json!({"depth":1,"maxNeighbors":4}); }
        let response = request_project(&router, Method::POST, &format!("/api/tools/{tool}/execute"), PROJECT_A, Some(json!({"data":data}))).await?;
        let result = json_body(response, StatusCode::OK).await?;
        assert_eq!(result[0]["id"], "seed");
        assert_eq!(result.as_array().ok_or("expected results")?.len(), if graph { 2 } else { 1 });
        if graph { assert_eq!(result[1]["id"], "neighbor"); }
    }
    Ok(())
}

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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pgvector via SCARLETT_PGVECTOR_TEST_PREFIX"]
async fn stored_scorer_reranks_project_candidates_and_rejects_foreign_scorer() -> Result<(), Box<dyn Error>> {
    let (db, pool) = database(true).await?;
    sqlx::query(r#"INSERT INTO scarlett_scorer_definitions (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt") VALUES ('candidate-judge','published','candidate-version','local','local',$1,now(),now())"#)
        .bind(PROJECT_A).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_scorer_definition_versions (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"createdAt") VALUES ('candidate-version','candidate-judge',1,'Candidate judge','llm-judge',$1,'Score relevance.',now())"#)
        .bind(json!({"provider":"openai","name":"fixture-judge"})).execute(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new().route("/v1/chat/completions", axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
        let score = if body["messages"][1]["content"].as_str().is_some_and(|text| text.contains("night sky")) { 0.9 } else { 0.1 };
        axum::Json(json!({"choices":[{"finish_reason":"stop","message":{"content":json!({"score":score,"reason":"fixture"}).to_string()}}]}))
    }));
    let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    let judge = crate::units::stored_judge_runtime::StoredJudgeConfig::gateway(&format!("http://{address}"), "fixture-key").map_err(std::io::Error::other)?;
    let router = mounted_http(&db, &pool, Some(vector_config())).await?.layer(axum::Extension(judge));
    for project in [PROJECT_A, PROJECT_B] {
        post_as(&router, "create-index", project, json!({"indexName":"chunks","dimension":2}), StatusCode::OK).await?;
        seed_chunks(&router, project, json!(["near","relevant"]), json!([[1,0],[0,1]]), json!([{"text":"river"},{"text":"night sky"}])).await?;
    }
    let query = json!({"indexName":"chunks","queryVector":[1,0],"topK":1,"rerank":{"scorer":"candidate-judge","query":"relevance","candidates":2}});
    let result = post_as(&router, "query", PROJECT_A, query.clone(), StatusCode::OK).await?;
    assert_eq!(result[0]["id"], "relevant");
    assert_eq!(result[0]["rerankScore"], 0.9);
    post_as(&router, "query", PROJECT_B, query, StatusCode::BAD_GATEWAY).await?;
    server.abort();
    Ok(())
}
