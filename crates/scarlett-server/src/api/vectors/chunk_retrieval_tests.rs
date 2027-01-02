use super::*;
use scarlett_runtime::embed::{chunk::chunk_message_text, local::LocalBge};

#[tokio::test]
#[ignore = "requires pgvector, SCARLETT_EMBED_MODEL_DIR and SCARLETT_EMBED_ORT_DYLIB"]
async fn stored_chunk_vectors_retrieve_each_source_passage() -> Result<(), Box<dyn Error>> {
    let model = LocalBge::load(
        &PathBuf::from(std::env::var("SCARLETT_EMBED_MODEL_DIR")?),
        &PathBuf::from(std::env::var("SCARLETT_EMBED_ORT_DYLIB")?),
    )?;
    let input = "astronomy pineapple volcano".encode_utf16().collect::<Vec<_>>();
    let chunks = chunk_message_text(&input, 10).iter()
        .map(|chunk| String::from_utf16(chunk)).collect::<Result<Vec<_>, _>>()?;
    assert_eq!(chunks, ["astronomy", "pineapple", "volcano"]);
    let vectors = model.embed(&chunks)?;
    let (router, _db) = build_router(true).await?;
    post(&router, "create-index", json!({"indexName":"passages","dimension":model.dimension().get(),"metric":"cosine"}), StatusCode::OK).await?;
    post(&router, "upsert", json!({
        "indexName":"passages", "ids":["sky","fruit","earth"],"vectors":vectors,
        "metadata":[{"part":0},{"part":1},{"part":2}]
    }), StatusCode::OK).await?;
    for (index, id) in ["sky", "fruit", "earth"].iter().enumerate() {
        let query = model.embed(&chunks[index..=index])?;
        let results = post(&router, "query", json!({"indexName":"passages","queryVector":query[0],"topK":1}), StatusCode::OK).await?;
        assert_eq!(results[0]["id"], *id);
        assert_eq!(results[0]["metadata"]["part"], index);
    }
    Ok(())
}
