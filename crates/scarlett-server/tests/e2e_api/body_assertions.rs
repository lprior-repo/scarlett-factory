use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

use super::data_surface::{contains, expect, id};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_create_patch_and_item_assert_body_and_stored_row() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("body-assert-datasets").await?);

    let created = stack
        .post(&owner, "/api/datasets", &json!({"name": "body-assert capitals"}))
        .await?;
    expect(&created, 200, "create dataset")?;
    let dataset = id(&created, "create dataset")?;
    anyhow::ensure!(
        created.json["name"] == "body-assert capitals" && created.json["id"] == dataset,
        "{}",
        created.text
    );
    let row_name: String = sqlx::query_scalar("SELECT name FROM scarlett_datasets WHERE id = $1")
        .bind(&dataset)
        .fetch_one(stack.pool())
        .await?;
    anyhow::ensure!(row_name == "body-assert capitals", "stored dataset name: {row_name}");

    let patched = stack
        .call(
            &owner,
            "PATCH",
            &format!("/api/datasets/{dataset}"),
            Some(&json!({"description": "world capitals", "metadata": {"region": "eu"}})),
        )
        .await?;
    expect(&patched, 200, "patch dataset")?;
    anyhow::ensure!(
        patched.json["description"] == "world capitals"
            && patched.json["metadata"]["region"] == "eu",
        "{}",
        patched.text
    );
    let row: (String, Value) = sqlx::query_as(
        "SELECT description, metadata FROM scarlett_datasets WHERE id = $1",
    )
    .bind(&dataset)
    .fetch_one(stack.pool())
    .await?;
    anyhow::ensure!(
        row.0 == "world capitals" && row.1["region"] == "eu",
        "stored dataset row: {row:?}"
    );

    let item = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"externalId": "fr", "input": {"question": "capital of France"}, "groundTruth": {"answer": "Paris"}}),
        )
        .await?;
    expect(&item, 200, "create dataset item")?;
    let item_id = id(&item, "create dataset item")?;
    anyhow::ensure!(
        item.json["externalId"] == "fr"
            && item.json["input"]["question"] == "capital of France"
            && item.json["groundTruth"]["answer"] == "Paris",
        "{}",
        item.text
    );
    let stored: (String, Value, Value) = sqlx::query_as(
        "SELECT \"externalId\", \"input\", \"groundTruth\" FROM scarlett_dataset_items WHERE id = $1",
    )
    .bind(&item_id)
    .fetch_one(stack.pool())
    .await?;
    anyhow::ensure!(
        stored.0 == "fr"
            && stored.1["question"] == "capital of France"
            && stored.2["answer"] == "Paris",
        "stored dataset item row: {stored:?}"
    );

    let listed = stack.get(&owner, "/api/datasets").await?;
    expect(&listed, 200, "list datasets")?;
    anyhow::ensure!(contains(&listed.json, "datasets", &dataset), "{}", listed.text);

    let deleted = stack.delete(&owner, &format!("/api/datasets/{dataset}")).await?;
    expect(&deleted, 200, "delete dataset")?;
    anyhow::ensure!(deleted.json["id"] == dataset, "{}", deleted.text);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_datasets WHERE id = $1",
    )
    .bind(&dataset)
    .fetch_one(stack.pool())
    .await?;
    anyhow::ensure!(remaining == 0, "dataset row survived delete: {remaining}");
    Ok(())
}
