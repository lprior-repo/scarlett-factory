use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::{contains, create_dataset, expect, id};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_crud_items_versions_and_deletes() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-datasets").await?);
    let dataset = create_dataset(&stack, &owner, "surface capitals").await?;

    let listed = stack.get(&owner, "/api/datasets").await?;
    expect(&listed, 200, "list datasets")?;
    anyhow::ensure!(
        contains(&listed.json, "datasets", &dataset),
        "created dataset missing from list: {}",
        listed.text
    );

    let patched = stack
        .call(
            &owner,
            "PATCH",
            &format!("/api/datasets/{dataset}"),
            Some(&json!({"description":"world capitals","metadata":{"region":"eu"}})),
        )
        .await?;
    expect(&patched, 200, "update dataset")?;
    anyhow::ensure!(
        patched.json["description"] == "world capitals" && patched.json["metadata"]["region"] == "eu",
        "{}",
        patched.text
    );

    let first = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"externalId":"fr","input":{"question":"capital of France"},"groundTruth":{"answer":"Paris"}}),
        )
        .await?;
    expect(&first, 200, "add item")?;
    let first_id = id(&first, "add item")?;

    let second = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"externalId":"de","input":{"question":"capital of Germany"},"groundTruth":{"answer":"Berlin"}}),
        )
        .await?;
    expect(&second, 200, "add second item")?;
    let second_id = id(&second, "add second item")?;

    let fetched = stack
        .get(&owner, &format!("/api/datasets/{dataset}/items/{first_id}"))
        .await?;
    expect(&fetched, 200, "get item")?;
    anyhow::ensure!(
        fetched.json["input"]["question"] == "capital of France"
            && fetched.json["groundTruth"]["answer"] == "Paris"
            && fetched.json["externalId"] == "fr",
        "{}",
        fetched.text
    );
    expect(
        &stack
            .get(&owner, &format!("/api/datasets/{dataset}/items/never-existed"))
            .await?,
        404,
        "missing item",
    )?;

    let items = stack
        .get(&owner, &format!("/api/datasets/{dataset}/items"))
        .await?;
    expect(&items, 200, "list items")?;
    anyhow::ensure!(
        contains(&items.json, "items", &first_id) && contains(&items.json, "items", &second_id),
        "{}",
        items.text
    );

    let batch = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items/batch"),
            &json!({"items":[
                {"externalId":"es","input":{"question":"capital of Spain"},"groundTruth":{"answer":"Madrid"}},
                {"externalId":"it","input":{"question":"capital of Italy"},"groundTruth":{"answer":"Rome"}}
            ]}),
        )
        .await?;
    expect(&batch, 200, "batch add items")?;
    anyhow::ensure!(
        batch.json["count"] == 2,
        "expected two inserted items: {}",
        batch.text
    );

    let updated = stack
        .call(
            &owner,
            "PATCH",
            &format!("/api/datasets/{dataset}/items/{first_id}"),
            Some(&json!({"groundTruth":{"answer":"Parijs"}})),
        )
        .await?;
    expect(&updated, 200, "update item")?;
    anyhow::ensure!(
        updated.json["groundTruth"]["answer"] == "Parijs"
            && updated.json["input"]["question"] == "capital of France",
        "{}",
        updated.text
    );

    let history = stack
        .get(&owner, &format!("/api/datasets/{dataset}/items/{first_id}/history"))
        .await?;
    expect(&history, 200, "item history")?;
    let history_rows = history.json["history"].as_array().ok_or_else(|| {
        anyhow::anyhow!("history missing: {}", history.text)
    })?;
    anyhow::ensure!(
        history_rows.len() >= 2
            && history_rows
                .iter()
                .any(|row| row["groundTruth"]["answer"] == "Paris"),
        "expected both item versions in history: {}",
        history.text
    );

    let versions = stack
        .get(&owner, &format!("/api/datasets/{dataset}/versions"))
        .await?;
    expect(&versions, 200, "list dataset versions")?;
    let version_rows = versions.json["versions"].as_array().ok_or_else(|| {
        anyhow::anyhow!("versions missing: {}", versions.text)
    })?;
    anyhow::ensure!(
        version_rows.len() >= 3,
        "expected at least three recorded versions: {}",
        versions.text
    );

    let old_version = version_rows
        .iter()
        .filter_map(|row| row["version"].as_i64())
        .min()
        .ok_or_else(|| anyhow::anyhow!("no versions: {}", versions.text))?;
    let historical = stack
        .get(
            &owner,
            &format!("/api/datasets/{dataset}/items/{first_id}/versions/{old_version}"),
        )
        .await?;
    expect(&historical, 200, "get item at historical version")?;
    anyhow::ensure!(
        historical.json["groundTruth"]["answer"] == "Paris",
        "expected the original ground truth at the first version: {}",
        historical.text
    );

    expect(
        &stack
            .delete(&owner, &format!("/api/datasets/{dataset}/items/{second_id}"))
            .await?,
        200,
        "delete item",
    )?;
    expect(
        &stack
            .get(&owner, &format!("/api/datasets/{dataset}/items/{second_id}"))
            .await?,
        404,
        "deleted item",
    )?;
    expect(
        &stack
            .get(&owner, &format!("/api/datasets/{dataset}/items"))
            .await?,
        200,
        "list after delete",
    )?;
    anyhow::ensure!(
        !contains(&stack.get(&owner, &format!("/api/datasets/{dataset}/items")).await?.json, "items", &second_id),
        "deleted item still listed"
    );

    let batch_ids = stack
        .get(&owner, &format!("/api/datasets/{dataset}/items"))
        .await?;
    let remaining: Vec<String> = batch_ids.json["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_str().map(str::to_owned))
        .collect();
    anyhow::ensure!(remaining.len() >= 3, "{}", batch_ids.text);
    let batch_deleted = stack
        .call(
            &owner,
            "DELETE",
            &format!("/api/datasets/{dataset}/items/batch"),
            Some(&json!({"itemIds":&remaining[1..]})),
        )
        .await?;
    expect(&batch_deleted, 200, "batch delete items")?;
    anyhow::ensure!(
        batch_deleted.json["deletedCount"].as_u64().is_some_and(|deleted| deleted >= remaining.len() as u64 - 1),
        "{}",
        batch_deleted.text
    );

    let purge_target = stack
        .get(&owner, &format!("/api/datasets/{dataset}/items"))
        .await?;
    let purged_id = purge_target.json["items"][0]["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("{}", purge_target.text))?
        .to_owned();
    expect(
        &stack
            .delete(&owner, &format!("/api/datasets/{dataset}/items/{purged_id}/purge"))
            .await?,
        200,
        "purge item",
    )?;
    let purged = stack
        .get(&owner, &format!("/api/datasets/{dataset}/items/{purged_id}"))
        .await?;
    expect(&purged, 200, "purged item still addressable")?;
    anyhow::ensure!(
        purged.json["input"].is_null() && purged.json["groundTruth"].is_null(),
        "purge did not clear item payloads: {}",
        purged.text
    );

    expect(
        &stack.delete(&owner, &format!("/api/datasets/{dataset}")).await?,
        200,
        "delete dataset",
    )?;
    expect(
        &stack.get(&owner, &format!("/api/datasets/{dataset}")).await?,
        404,
        "deleted dataset",
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_comparison_reads_results_and_enforces_project_scope() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("comparison-owner").await?);
    let stranger = Caller::project(stack.project("comparison-stranger").await?);
    let dataset = create_dataset(&stack, &owner, "comparison dataset").await?;
    let item = stack.post(&owner, &format!("/api/datasets/{dataset}/items"),
        &json!({"input":{"question":"capital"},"groundTruth":{"answer":"Paris"}})).await?;
    expect(&item, 200, "create comparison item")?;
    let item_id = id(&item, "create comparison item")?;
    let mut experiments = Vec::new();
    for answer in ["Paris", "Lyon"] {
        let experiment = stack.post(&owner, &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"name":answer})).await?;
        expect(&experiment, 200, "create comparison experiment")?;
        let experiment_id = experiment.json["experimentId"].as_str()
            .ok_or_else(|| anyhow::anyhow!("missing experiment ID"))?.to_owned();
        let result = stack.post(&owner,
            &format!("/api/datasets/{dataset}/experiments/{experiment_id}/results"),
            &json!({"itemId":item_id,"output":{"answer":answer}})).await?;
        expect(&result, 200, "submit comparison result")?;
        experiments.push(experiment_id);
    }
    let path = format!("/api/datasets/{dataset}/compare");
    let body = json!({"experimentIds":experiments});
    let comparison = stack.post(&owner, &path, &body).await?;
    expect(&comparison, 200, "compare experiments")?;
    let rows = comparison.json["items"].as_array()
        .ok_or_else(|| anyhow::anyhow!("missing comparison items"))?;
    let row = rows.iter().find(|row| row["itemId"] == item_id)
        .ok_or_else(|| anyhow::anyhow!("missing comparison item"))?;
    anyhow::ensure!(comparison.json["baselineId"] == experiments[0]
        && row["results"][&experiments[0]]["output"]["answer"] == "Paris"
        && row["results"][&experiments[1]]["output"]["answer"] == "Lyon",
        "comparison did not preserve experiment results: {}", comparison.text);
    expect(&stack.post(&stranger, &path, &body).await?, 404, "foreign comparison")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_experiments_results_and_deletes() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-experiments").await?);
    let stranger = Caller::project(stack.project("surface-experiments-other").await?);
    let dataset = create_dataset(&stack, &owner, "surface experiment capitals").await?;
    let item = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"input":{"question":"capital of France"},"groundTruth":{"answer":"Paris"}}),
        )
        .await?;
    expect(&item, 200, "add item")?;
    let item_id = id(&item, "add item")?;

    let experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"name":"surface baseline"}),
        )
        .await?;
    expect(&experiment, 200, "create experiment")?;
    let experiment_id = experiment.json["experimentId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create experiment: no experimentId in {}", experiment.text))?;

    let listed = stack
        .get(&owner, &format!("/api/datasets/{dataset}/experiments"))
        .await?;
    expect(&listed, 200, "list dataset experiments")?;
    anyhow::ensure!(
        contains(&listed.json, "experiments", &experiment_id),
        "{}",
        listed.text
    );

    let missing_dataset = stack
        .get(&owner, "/api/datasets/never-existed/experiments")
        .await?;
    expect(&missing_dataset, 404, "experiments of missing dataset")?;

    let results_path = format!("/api/datasets/{dataset}/experiments/{experiment_id}/results");
    let submitted = stack
        .post(
            &owner,
            &results_path,
            &json!({"itemId":item_id,"output":{"answer":"Paris"}}),
        )
        .await?;
    expect(&submitted, 200, "submit experiment result")?;

    let results = stack.get(&owner, &results_path).await?;
    expect(&results, 200, "list experiment results")?;
    let rows = results.json["results"].as_array().ok_or_else(|| {
        anyhow::anyhow!("results missing: {}", results.text)
    })?;
    anyhow::ensure!(
        rows.iter().any(|row| {
            row["itemId"].as_str() == Some(item_id.as_str())
                && row["output"]["answer"] == "Paris"
                && row["groundTruth"]["answer"] == "Paris"
        }),
        "submitted result not readable: {}",
        results.text
    );

    let all = stack.get(&owner, "/api/experiments").await?;
    expect(&all, 200, "list all experiments")?;
    anyhow::ensure!(
        contains(&all.json, "experiments", &experiment_id),
        "{}",
        all.text
    );

    let any = stack
        .get(&owner, &format!("/api/experiments/{experiment_id}"))
        .await?;
    expect(&any, 200, "get experiment")?;
    anyhow::ensure!(
        any.json["id"] == experiment_id && any.json["datasetId"] == dataset,
        "{}",
        any.text
    );

    let review = stack.get(&owner, "/api/experiments/review-summary").await?;
    expect(&review, 200, "experiment review summary")?;
    let counts = review.json["counts"].as_array().ok_or_else(|| {
        anyhow::anyhow!("counts missing: {}", review.text)
    })?;
    anyhow::ensure!(
        counts.iter().any(|count| {
            count["experimentId"].as_str() == Some(experiment_id.as_str()) && count["total"] == 1
        }),
        "submitted result missing from review summary: {}",
        review.text
    );

    expect(
        &stack
            .get(&stranger, &format!("/api/experiments/{experiment_id}"))
            .await?,
        404,
        "experiment from another project",
    )?;

    expect(
        &stack
            .delete(
                &owner,
                &format!("/api/datasets/{dataset}/experiments/{experiment_id}"),
            )
            .await?,
        200,
        "delete dataset experiment",
    )?;
    expect(
        &stack
            .get(&owner, &format!("/api/experiments/{experiment_id}"))
            .await?,
        404,
        "deleted experiment",
    )?;

    let second = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"name":"surface temporary"}),
        )
        .await?;
    expect(&second, 200, "create second experiment")?;
    let second_id = second.json["experimentId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create second experiment: no experimentId in {}", second.text))?;
    expect(
        &stack
            .delete(&owner, &format!("/api/experiments/{second_id}"))
            .await?,
        200,
        "delete experiment directly",
    )?;
    expect(
        &stack
            .get(&owner, &format!("/api/experiments/{second_id}"))
            .await?,
        404,
        "directly deleted experiment",
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn experiment_result_review_lifecycle() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-review").await?);
    let dataset = create_dataset(&stack, &owner, "surface review").await?;
    let item = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"input":{"question":"capital of France"},"groundTruth":{"answer":"Paris"}}),
        )
        .await?;
    expect(&item, 200, "add item")?;
    let item_id = id(&item, "add item")?;
    let experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false}),
        )
        .await?;
    expect(&experiment, 200, "create experiment")?;
    let experiment_id = experiment.json["experimentId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create experiment: no experimentId in {}", experiment.text))?;
    let results_path = format!("/api/datasets/{dataset}/experiments/{experiment_id}/results");
    let submitted = stack
        .post(
            &owner,
            &results_path,
            &json!({"itemId":item_id,"output":{"answer":"Paris"}}),
        )
        .await?;
    expect(&submitted, 200, "submit result")?;
    let result_id = submitted.json["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no result id: {}", submitted.text))?
        .to_owned();

    let reviewed = stack
        .call(
            &owner,
            "PATCH",
            &format!("{results_path}/{result_id}"),
            Some(&json!({"status":"reviewed","comment":"looks right","tags":["capitals"]})),
        )
        .await?;
    expect(&reviewed, 200, "review result")?;
    anyhow::ensure!(
        reviewed.json["status"] == "reviewed" && reviewed.json["comment"] == "looks right",
        "{}",
        reviewed.text
    );

    let listed = stack
        .get(
            &owner,
            &format!("{results_path}?status=reviewed&tags=capitals"),
        )
        .await?;
    expect(&listed, 200, "list filtered results")?;
    let rows = listed.json["results"].as_array().ok_or_else(|| {
        anyhow::anyhow!("results missing: {}", listed.text)
    })?;
    anyhow::ensure!(
        rows.iter().any(|row| row["id"].as_str() == Some(result_id.as_str())),
        "reviewed result not returned by filtered list: {}",
        listed.text
    );

    expect(
        &stack
            .call(
                &owner,
                "PATCH",
                &format!("{results_path}/{result_id}"),
                Some(&json!({"status":"not-a-status"})),
            )
            .await?,
        400,
        "invalid review status",
    )?;

    expect(
        &stack
            .post(
                &owner,
                &results_path,
                &json!({"itemId":item_id,"output":{"answer":"Paris"},"attempt":1}),
            )
            .await?,
        200,
        "retry attempt",
    )?;

    let finalized = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments/{experiment_id}/finalize"),
            &json!({"start":false}),
        )
        .await?;
    expect(&finalized, 200, "finalize experiment")?;

    let after = stack
        .get(&owner, &format!("/api/experiments/{experiment_id}"))
        .await?;
    expect(&after, 200, "get finalized experiment")?;
    anyhow::ensure!(
        after.json["status"] == "completed"
            && after.json["succeededCount"] == 1
            && after.json["failedCount"] == 0,
        "expected both attempts for one item to count once: {}",
        after.text
    );

    let blocked = stack
        .post(
            &owner,
            &results_path,
            &json!({"itemId":item_id,"output":{"answer":"Paris"}}),
        )
        .await?;
    expect(&blocked, 409, "submit to completed experiment")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_create_experiments_guard_rails() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-guards").await?);
    let empty_dataset = create_dataset(&stack, &owner, "surface empty").await?;
    let started = stack
        .post(
            &owner,
            &format!("/api/datasets/{empty_dataset}/experiments"),
            &json!({"start":true}),
        )
        .await?;
    expect(&started, 400, "start experiment without target")?;

    let dataset = create_dataset(&stack, &owner, "surface guards").await?;
    let item = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"input":{"question":"capital of France"}}),
        )
        .await?;
    expect(&item, 200, "add item")?;

    let scorer_experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"scorerIds":["missing-scorer"]}),
        )
        .await?;
    expect(&scorer_experiment, 400, "scorers require a target")?;

    let target_experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"targetType":"agent","targetId":"no-such-agent"}),
        )
        .await?;
    expect(&target_experiment, 404, "missing target")?;

    let half_target = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"targetType":"agent"}),
        )
        .await?;
    expect(&half_target, 400, "target without target id")?;

    let item_id = id(&item, "add item")?;
    let experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false,"name":"surface echo"}),
        )
        .await?;
    expect(&experiment, 200, "create experiment")?;
    let experiment_id = experiment.json["experimentId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create experiment: no experimentId in {}", experiment.text))?;
    let results_path = format!("/api/datasets/{dataset}/experiments/{experiment_id}/results");

    expect(
        &stack
            .post(&owner, &results_path, &json!({"output":{"answer":"x"}}))
            .await?,
        400,
        "result without item id",
    )?;
    expect(
        &stack
            .post(
                &owner,
                &results_path,
                &json!({"itemId":"never-existed","output":{"answer":"x"}}),
            )
            .await?,
        404,
        "result for missing item",
    )?;
    expect(
        &stack
            .post(
                &owner,
                &format!("/api/datasets/{dataset}/experiments/never-existed/results"),
                &json!({"itemId":item_id,"output":{"answer":"x"}}),
            )
            .await?,
        404,
        "result for missing experiment",
    )?;

    let id_experiment = stack
        .call(
            &owner,
            "POST",
            &format!("/api/datasets/{dataset}/experiments"),
            Some(&json!({"start":false,"id":"surface-explicit","name":"surface explicit"})),
        )
        .await?;
    expect(&id_experiment, 200, "create experiment with explicit id")?;
    let echoed = stack
        .call(
            &owner,
            "POST",
            &format!("/api/datasets/{dataset}/experiments"),
            Some(&json!({"start":false,"id":"surface-explicit","name":"surface explicit"})),
        )
        .await?;
    expect(&echoed, 200, "idempotent experiment create")?;
    anyhow::ensure!(
        echoed.json["experimentId"] == "surface-explicit",
        "explicit id not echoed: {}",
        echoed.text
    );

    let results = stack
        .get(&owner, &format!("/api/datasets/{dataset}/experiments/surface-explicit/results"))
        .await?;
    expect(&results, 200, "explicit id results")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_items_search_pagination_and_batch_additions() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-items").await?);
    let dataset = create_dataset(&stack, &owner, "surface search").await?;
    let items_path = format!("/api/datasets/{dataset}/items");
    for city in ["Amsterdam", "Bern", "Cairo", "Dublin"] {
        let added = stack
            .post(
                &owner,
                &items_path,
                &json!({"externalId":city.to_lowercase(),"input":{"city":city},"groundTruth":{"capital":city}}),
            )
            .await?;
        expect(&added, 200, "add item")?;
    }

    let search = stack
        .get(&owner, &format!("{items_path}?search=Berlin"))
        .await?;
    expect(&search, 200, "search items")?;
    let rows = search.json["items"].as_array().ok_or_else(|| {
        anyhow::anyhow!("items missing: {}", search.text)
    })?;
    anyhow::ensure!(
        rows.is_empty(),
        "search should not match unrelated cities: {}",
        search.text
    );

    let search = stack
        .get(&owner, &format!("{items_path}?search=Amsterdam"))
        .await?;
    expect(&search, 200, "search matching item")?;
    let rows = search.json["items"].as_array().ok_or_else(|| {
        anyhow::anyhow!("items missing: {}", search.text)
    })?;
    anyhow::ensure!(
        rows.len() == 1 && rows[0]["input"]["city"] == "Amsterdam",
        "search did not return the matching item: {}",
        search.text
    );

    let page = stack
        .get(&owner, &format!("{items_path}?perPage=2&page=0"))
        .await?;
    expect(&page, 200, "paged items")?;
    let rows = page.json["items"].as_array().ok_or_else(|| {
        anyhow::anyhow!("items missing: {}", page.text)
    })?;
    anyhow::ensure!(
        rows.len() == 2 && page.json["pagination"]["total"] == 4 && page.json["pagination"]["hasMore"] == true,
        "pagination did not honor perPage: {}",
        page.text
    );
    let first_page_ids: Vec<String> = rows
        .iter()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect();
    let next = stack
        .get(&owner, &format!("{items_path}?perPage=2&page=1"))
        .await?;
    expect(&next, 200, "second page items")?;
    let next_ids: Vec<String> = next.json["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect();
    anyhow::ensure!(
        first_page_ids.iter().all(|id| !next_ids.contains(id)) && next_ids.len() == 2,
        "pages overlapped: {} {}",
        page.text,
        next.text
    );

    let batch = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items/batch"),
            &json!({"items":[
                {"externalId":"amsterdam","input":{"city":"Amsterdam"},"groundTruth":{"capital":"Amsterdam"}},
                {"externalId":"bern","input":{"city":"Bern"},"groundTruth":{"capital":"Bern"}}
            ]}),
        )
        .await?;
    expect(&batch, 200, "duplicate batch items replay")?;
    let rows = batch.json["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("batch items missing: {}", batch.text))?;
    anyhow::ensure!(
        rows.len() == 2 && rows.iter().all(|row| row["id"].as_str().is_some()),
        "replayed batch did not echo every item: {}",
        batch.text
    );

    let total = stack.get(&owner, &items_path).await?;
    expect(&total, 200, "list after replay")?;
    anyhow::ensure!(
        total.json["pagination"]["total"] == 4,
        "duplicate batch items created new rows: {}",
        total.text
    );

    let bad_batch = stack
        .call(
            &owner,
            "DELETE",
            &format!("/api/datasets/{dataset}/items/batch"),
            Some(&json!({"itemIds":[]})),
        )
        .await?;
    expect(&bad_batch, 200, "empty batch delete")?;
    anyhow::ensure!(
        bad_batch.json["deletedCount"] == 0,
        "{}",
        bad_batch.text
    );
    let bad_batch = stack
        .call(
            &owner,
            "DELETE",
            &format!("/api/datasets/{dataset}/items/batch"),
            Some(&json!({})),
        )
        .await?;
    expect(&bad_batch, 400, "batch delete without item ids")?;

    let other = Caller::project(stack.project("surface-items-other").await?);
    expect(
        &stack
            .get(&other, &format!("/api/datasets/{dataset}/items"))
            .await?,
        404,
        "items of another project",
    )?;
    expect(
        &stack
            .delete(&other, &format!("/api/datasets/{dataset}"))
            .await?,
        404,
        "delete dataset from another project",
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dataset_item_purge_redacts_experiment_results() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-purge").await?);
    let dataset = create_dataset(&stack, &owner, "surface purge").await?;
    let item = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/items"),
            &json!({"input":{"secret":"**redacted**"},"groundTruth":{"secret":"**redacted**"},"metadata":{"note":"keep marker"}}),
        )
        .await?;
    expect(&item, 200, "add item")?;
    let item_id = id(&item, "add item")?;
    let experiment = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments"),
            &json!({"start":false}),
        )
        .await?;
    expect(&experiment, 200, "create experiment")?;
    let experiment_id = experiment.json["experimentId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create experiment: no experimentId in {}", experiment.text))?;
    let results_path = format!("/api/datasets/{dataset}/experiments/{experiment_id}/results");
    let submitted = stack
        .post(
            &owner,
            &results_path,
            &json!({"itemId":item_id,"output":{"secret":"**redacted**"},"comment":"private note","tags":["private"]}),
        )
        .await?;
    expect(&submitted, 200, "submit result")?;
    let result_id = submitted.json["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no result id: {}", submitted.text))?
        .to_owned();

    expect(
        &stack
            .delete(&owner, &format!("/api/datasets/{dataset}/items/{item_id}/purge"))
            .await?,
        200,
        "purge item",
    )?;
    expect(
        &stack
            .delete(&owner, &format!("/api/datasets/{dataset}/items/never-existed/purge"))
            .await?,
        404,
        "purge missing item",
    )?;

    let results = stack.get(&owner, &results_path).await?;
    expect(&results, 200, "list results after purge")?;
    let rows = results.json["results"].as_array().ok_or_else(|| {
        anyhow::anyhow!("results missing: {}", results.text)
    })?;
    let purged = rows
        .iter()
        .find(|row| row["id"].as_str() == Some(result_id.as_str()))
        .ok_or_else(|| anyhow::anyhow!("purged result disappeared: {}", results.text))?;
    anyhow::ensure!(
        purged["metadata"]["__purged"] == true
            && purged["output"].is_null()
            && purged["comment"].is_null()
            && purged["tags"].is_null()
            && purged["status"] == "needs-review",
        "purge did not redact the experiment result: {}",
        results.text
    );

    let finalized = stack
        .post(
            &owner,
            &format!("/api/datasets/{dataset}/experiments/{experiment_id}/finalize"),
            &json!({"start":false}),
        )
        .await?;
    expect(&finalized, 200, "finalize after purge")?;
    let after = stack
        .get(&owner, &format!("/api/experiments/{experiment_id}"))
        .await?;
    expect(&after, 200, "get experiment after purge")?;
    anyhow::ensure!(
        after.json["status"] == "completed"
            && after.json["succeededCount"] == 1
            && after.json["failedCount"] == 0,
        "a purged result has no error and must count as succeeded: {}",
        after.text
    );
    Ok(())
}
