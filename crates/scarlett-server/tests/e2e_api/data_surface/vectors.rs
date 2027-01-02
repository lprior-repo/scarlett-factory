use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn vector_store_list_describe_and_delete_are_project_scoped() -> anyhow::Result<()> {
    let stack = Stack::start_with(vec![
        ("SCARLETT_VECTOR_STORE_NAME".to_owned(), "surface-vectors".to_owned()),
        ("SCARLETT_VECTOR_SCHEMA".to_owned(), "surface_vectors".to_owned()),
    ])
    .await?;
    let project = stack.project("surface-vectors").await?;
    let other = stack.project("surface-vectors-other").await?;
    let owner = Caller::project(project);
    let stranger = Caller::project(other);

    let vectors = stack.get(&owner, "/api/vectors").await?;
    expect(&vectors, 200, "list vectors")?;
    anyhow::ensure!(
        vectors.json["vectors"].as_array().is_some_and(|vectors| vectors.iter().any(|vector| {
            vector["name"] == "surface-vectors" && vector["id"] == "surface-vectors" && vector["type"] == "PgVector"
        })),
        "configured vector store missing: {}",
        vectors.text
    );
    expect(&stack.get(&owner, "/api/vector/missing/indexes").await?, 404, "unknown vector store")?;
    expect(&stack.get(&Caller::local(), "/api/vector/surface-vectors/indexes").await?, 400, "project required")?;

    let created = stack
        .post(
            &owner,
            "/api/vector/surface-vectors/create-index",
            &json!({"indexName":"surface_index","dimension":3,"metric":"cosine"}),
        )
        .await?;
    expect(&created, 200, "create index")?;
    anyhow::ensure!(created.json["success"] == true, "{}", created.text);

    let indexes = stack.get(&owner, "/api/vector/surface-vectors/indexes").await?;
    expect(&indexes, 200, "list indexes")?;
    anyhow::ensure!(
        indexes.json.as_array().is_some_and(|indexes| indexes.iter().any(|index| index == "surface_index")),
        "created index missing: {}",
        indexes.text
    );
    let other_indexes = stack.get(&stranger, "/api/vector/surface-vectors/indexes").await?;
    expect(&other_indexes, 200, "other project indexes")?;
    anyhow::ensure!(other_indexes.json == json!([]), "index leaked across projects: {}", other_indexes.text);

    let upserted = stack
        .post(
            &owner,
            "/api/vector/surface-vectors/upsert",
            &json!({
                "indexName":"surface_index",
                "ids":["surface-a","surface-b"],
                "vectors":[[1.0,0.0,0.0],[0.0,1.0,0.0]],
                "metadata":[{"city":"Paris"},{"city":"Berlin"}]
            }),
        )
        .await?;
    expect(&upserted, 200, "upsert vectors")?;
    anyhow::ensure!(
        upserted.json.as_array().is_some_and(|ids| ids == &json!(["surface-a","surface-b"])),
        "upsert did not return ids: {}",
        upserted.text
    );

    let described = stack.get(&owner, "/api/vector/surface-vectors/indexes/surface_index").await?;
    expect(&described, 200, "describe index")?;
    anyhow::ensure!(
        described.json["dimension"] == 3 && described.json["count"] == 2 && described.json["metric"] == "cosine",
        "index stats did not round trip: {}",
        described.text
    );
    expect(
        &stack.get(&stranger, "/api/vector/surface-vectors/indexes/surface_index").await?,
        404,
        "other project index",
    )?;
    expect(
        &stack.get(&owner, "/api/vector/surface-vectors/indexes/missing").await?,
        404,
        "missing index",
    )?;

    expect(
        &stack.delete(&stranger, "/api/vector/surface-vectors/indexes/surface_index").await?,
        404,
        "other project delete",
    )?;
    let deleted = stack.delete(&owner, "/api/vector/surface-vectors/indexes/surface_index").await?;
    expect(&deleted, 200, "delete index")?;
    anyhow::ensure!(deleted.json["success"] == true, "{}", deleted.text);
    expect(
        &stack.get(&owner, "/api/vector/surface-vectors/indexes/surface_index").await?,
        404,
        "deleted index",
    )?;
    let remaining = stack.get(&owner, "/api/vector/surface-vectors/indexes").await?;
    expect(&remaining, 200, "indexes after delete")?;
    anyhow::ensure!(remaining.json == json!([]), "deleted index remains listed: {}", remaining.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn embedders_reports_the_embedded_catalog() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = Caller::local();
    let embedders = stack.get(&caller, "/api/embedders").await?;
    expect(&embedders, 200, "list embedders")?;
    anyhow::ensure!(
        embedders.json["embedders"].as_array().is_some_and(|embedders| embedders.iter().any(|embedder| {
            embedder["id"] == "openai/text-embedding-3-small" && embedder["dimensions"] == 1536
        })),
        "embedded embedder catalog missing: {}",
        embedders.text
    );
    Ok(())
}
