use serde_json::{json, Value};

use crate::kit::{button, until, World};

pub(crate) fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn dialog_button(name: &str) -> String {
    format!("//*[@role='alertdialog']//button[normalize-space(.)='{name}']")
}

pub(crate) async fn call(
    world: &World,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<(u16, Value)> {
    world
        .api(method, Some(world.project), path, body.as_ref())
        .await
}

pub(crate) async fn ok(
    world: &World,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    let (status, reply) = call(world, method, path, body).await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "{method} {path} answered {status}: {reply}"
    );
    Ok(reply)
}

async fn status_of(world: &World, path: &str) -> anyhow::Result<u16> {
    Ok(call(world, "GET", path, None).await?.0)
}

async fn make_dataset(
    world: &World,
    name: &str,
    items: usize,
) -> anyhow::Result<(String, Vec<String>)> {
    let dataset = ok(
        world,
        "POST",
        "/api/datasets",
        Some(json!({"name": name, "description": "seeded"})),
    )
    .await?;
    let id = dataset["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("dataset has no id: {dataset}"))?
        .to_owned();
    let mut ids = Vec::new();
    for number in 0..items {
        let item = ok(
            world,
            "POST",
            &format!("/api/datasets/{id}/items"),
            Some(json!({"input": {"question": format!("question {number}")}, "groundTruth": {"answer": format!("answer {number}")}})),
        )
        .await?;
        ids.push(
            item["id"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("item has no id: {item}"))?
                .to_owned(),
        );
    }
    Ok((id, ids))
}

async fn make_experiment(
    world: &World,
    dataset: &str,
    name: &str,
    items: &[String],
) -> anyhow::Result<(String, Vec<String>)> {
    let created = ok(
        world,
        "POST",
        &format!("/api/datasets/{dataset}/experiments"),
        Some(json!({"name": name, "start": false})),
    )
    .await?;
    let id = created["experimentId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no experimentId: {created}"))?
        .to_owned();
    let mut results = Vec::new();
    for item in items {
        let result = ok(
            world,
            "POST",
            &format!("/api/datasets/{dataset}/experiments/{id}/results"),
            Some(json!({"itemId": item, "output": {"answer": "from the model"}})),
        )
        .await?;
        let result_id = result["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("no result id: {result}"))?
            .to_owned();
        ok(
            world,
            "PATCH",
            &format!("/api/datasets/{dataset}/experiments/{id}/results/{result_id}"),
            Some(json!({"status": "needs-review"})),
        )
        .await?;
        results.push(result_id);
    }
    ok(
        world,
        "POST",
        &format!("/api/datasets/{dataset}/experiments/{id}/finalize"),
        Some(json!({})),
    )
    .await?;
    Ok((id, results))
}

pub(crate) fn scorer_payload(name: &str) -> Value {
    json!({
        "name": name,
        "description": "seeded",
        "type": "llm-judge",
        "model": {"provider": "openai", "name": "scripted"},
        "instructions": "Score the answer from 0 to 1.",
        "scoreRange": {"min": 0.0, "max": 1.0},
        "defaultSampling": {"type": "none"}
    })
}

pub async fn seed(world: &mut World) -> Vec<String> {
    let mut notes = Vec::new();
    match make_dataset(world, "E2E Dataset", 2).await {
        Ok((dataset, items)) => {
            world.ids.insert("dataset_id".into(), dataset.clone());
            world.ids.insert("item_id".into(), items[0].clone());
            match make_experiment(world, &dataset, "E2E Experiment", &items).await {
                Ok((experiment, _)) => {
                    world.ids.insert("experiment_id".into(), experiment);
                }
                Err(error) => notes.push(format!("seed experiment: {error:#}")),
            }
        }
        Err(error) => notes.push(format!("seed dataset: {error:#}")),
    }
    match call(
        world,
        "POST",
        "/api/stored/scorers",
        Some(scorer_payload("E2E Scorer")),
    )
    .await
    {
        Ok((status, reply)) if (200..300).contains(&status) => {
            let id = reply["id"].as_str().unwrap_or("e2e-scorer").to_owned();
            world.ids.insert("scorer_id".into(), id);
        }
        Ok((status, reply)) => notes.push(format!("seed scorer answered {status}: {reply}")),
        Err(error) => notes.push(format!("seed scorer: {error:#}")),
    }
    notes
}

async fn dataset_names(world: &World) -> anyhow::Result<Vec<(String, String)>> {
    let page = ok(world, "GET", "/api/datasets?page=0&perPage=100", None).await?;
    Ok(page["datasets"]
        .as_array()
        .map(|all| {
            all.iter()
                .map(|d| {
                    (
                        d["id"].as_str().unwrap_or_default().to_owned(),
                        d["name"].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default())
}

pub async fn datasets_crud(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let name = "Browser dataset";
    world
        .goto(&format!("/factories/{project}/datasets"))
        .await?;
    world.settled().await?;
    world.click(&button("New dataset")).await?;
    world.fill(&by_id("create-dataset-name"), name).await?;
    world.block("*/api/datasets").await?;
    world.click(&button("Create dataset")).await?;
    world.wait_text("Failed to create dataset").await?;
    anyhow::ensure!(
        !dataset_names(world).await?.iter().any(|(_, n)| n == name),
        "a failed create must not store the dataset"
    );
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Create dataset")).await?;
    world.wait_path("/datasets/").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/datasets").await? == 1,
        "a double click on Create dataset must send one request"
    );
    let stored = dataset_names(world).await?;
    let matching: Vec<_> = stored.iter().filter(|(_, n)| n == name).collect();
    anyhow::ensure!(
        matching.len() == 1,
        "exactly one dataset named {name} expected, found {}",
        matching.len()
    );
    let dataset = matching[0].0.clone();

    let item_box = by_id("new-dataset-item");
    world.wait_text(name).await?;
    world.click(&button("New item")).await?;
    world
        .fill(
            &item_box,
            r#"{"input":{"question":"typed in the browser"}}"#,
        )
        .await?;
    world.block("*/api/datasets/*/items").await?;
    world.click(&button("Create item")).await?;
    world.wait_text("Failed to create dataset item").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Create item")).await?;
    let items_path = format!("/api/datasets/{dataset}/items?page=0&perPage=100");
    let item = until("the created item in the API", || {
        let items_path = items_path.clone();
        async move {
            let page = ok(world, "GET", &items_path, None).await?;
            Ok(page["items"]
                .as_array()
                .and_then(|all| all.first().cloned()))
        }
    })
    .await?;
    anyhow::ensure!(
        item["input"]["question"] == "typed in the browser",
        "stored item differs: {item}"
    );
    anyhow::ensure!(
        world
            .sent(mark, "POST", &format!("/api/datasets/{dataset}/items"))
            .await?
            == 1,
        "a double click on Create item must send one request"
    );
    let item_id = item["id"].as_str().unwrap_or_default().to_owned();

    world
        .goto(&format!(
            "/factories/{project}/datasets/{dataset}/items/{item_id}"
        ))
        .await?;
    world.settled().await?;
    world.click(&button("Delete item")).await?;
    world.click(&button("Cancel delete")).await?;
    world.gone(&button("Confirm delete")).await?;
    anyhow::ensure!(
        ok(world, "GET", &items_path, None).await?["items"]
            .as_array()
            .is_some_and(|all| all.len() == 1),
        "cancelling the confirmation must keep the item"
    );
    world.click(&button("Delete item")).await?;
    world.block("*/api/datasets/*/items/*").await?;
    world.click(&button("Confirm delete")).await?;
    world.wait_text("Failed to delete dataset item").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Confirm delete")).await?;
    until("the item to be deleted", || {
        let items_path = items_path.clone();
        async move {
            let page = ok(world, "GET", &items_path, None).await?;
            Ok(page["items"]
                .as_array()
                .is_some_and(Vec::is_empty)
                .then_some(()))
        }
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(
                mark,
                "DELETE",
                &format!("/api/datasets/{dataset}/items/{item_id}")
            )
            .await?
            == 1,
        "a double click on Confirm delete must send one request"
    );

    world
        .goto(&format!("/factories/{project}/datasets/{dataset}/edit"))
        .await?;
    world.settled().await?;
    world
        .fill(&by_id("edit-dataset-description"), "edited in the browser")
        .await?;
    world.block(&format!("*/api/datasets/{dataset}")).await?;
    world.click(&button("Save changes")).await?;
    world.wait_text("Failed to update dataset").await?;
    anyhow::ensure!(
        ok(world, "GET", &format!("/api/datasets/{dataset}"), None).await?["description"]
            != "edited in the browser",
        "a failed save must not change the dataset"
    );
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Save changes")).await?;
    until("the edit page to close", || async move {
        Ok((!world.path().await?.ends_with("/edit")).then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(mark, "PATCH", &format!("/api/datasets/{dataset}"))
            .await?
            == 1,
        "a double click on Save changes must send one request"
    );
    let saved = ok(world, "GET", &format!("/api/datasets/{dataset}"), None).await?;
    anyhow::ensure!(
        saved["description"] == "edited in the browser",
        "saved dataset differs: {saved}"
    );
    Ok(())
}

pub async fn experiments_crud(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let (dataset, items) = make_dataset(world, "Experiment crud dataset", 1).await?;
    let (experiment, _) = make_experiment(world, &dataset, "Before rename", &items).await?;
    let url = format!("/factories/{project}/experiments/{experiment}");
    let read = format!("/api/datasets/{dataset}/experiments/{experiment}");
    world.goto(&url).await?;
    world.settled().await?;
    world
        .fill(&by_id("rename-experiment-name"), "After rename")
        .await?;
    world.block(&format!("*{read}")).await?;
    world.click(&button("Save changes")).await?;
    world.wait_text("Failed to rename experiment").await?;
    anyhow::ensure!(
        ok(world, "GET", &read, None).await?["name"] == "Before rename",
        "a failed rename must not change the experiment"
    );
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Retry save")).await?;
    until("the renamed experiment in the API", || {
        let read = read.clone();
        async move { Ok((ok(world, "GET", &read, None).await?["name"] == "After rename").then_some(())) }
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "PATCH", &read).await? == 1,
        "a double click on Retry save must send one request"
    );

    world.click(&button("Delete experiment")).await?;
    world.click(&dialog_button("Cancel")).await?;
    world.gone("//*[@role='alertdialog']").await?;
    anyhow::ensure!(
        status_of(world, &read).await? == 200,
        "cancelling the confirmation must keep the experiment"
    );
    world.click(&button("Delete experiment")).await?;
    world
        .block(&format!("*/api/experiments/{experiment}"))
        .await?;
    world.click(&dialog_button("Delete experiment")).await?;
    world.wait_text("Failed to delete experiment").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world
        .double_click(&dialog_button("Delete experiment"))
        .await?;
    until("the experiment to be deleted", || {
        let read = read.clone();
        async move { Ok((status_of(world, &read).await? == 404).then_some(())) }
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(mark, "DELETE", &format!("/api/experiments/{experiment}"))
            .await?
            == 1,
        "a double click on the confirm button must send one request"
    );
    world.wait_path("/experiments").await?;
    Ok(())
}

pub async fn review_queue(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let (dataset, items) = make_dataset(world, "Review dataset", 2).await?;
    let (experiment, results) =
        make_experiment(world, &dataset, "Review experiment", &items).await?;
    let results_path =
        format!("/api/datasets/{dataset}/experiments/{experiment}/results?page=0&perPage=100");
    let status_of_result = |id: String| {
        let results_path = results_path.clone();
        async move {
            let page = ok(world, "GET", &results_path, None).await?;
            Ok::<_, anyhow::Error>(
                page["results"]
                    .as_array()
                    .and_then(|all| all.iter().find(|r| r["id"] == id.as_str()).cloned())
                    .unwrap_or(Value::Null),
            )
        }
    };

    world
        .goto(&format!(
            "/factories/{project}/experiments/{experiment}/items/{}",
            items[0]
        ))
        .await?;
    world.settled().await?;
    let form = format!("//form[@aria-label='Review result {}']", results[0]);
    world
        .click(&format!("{form}//select/option[@value='reviewed']"))
        .await?;
    world.fill(&format!("{form}//input"), "needs-work").await?;
    world.block("*/results/*").await?;
    world
        .click(&format!("{form}//button[normalize-space(.)='Save review']"))
        .await?;
    world.wait_text("Failed to update result").await?;
    anyhow::ensure!(
        status_of_result(results[0].clone()).await?["status"] == "needs-review",
        "a failed save must not change the review"
    );
    world.unblock().await?;
    let mark = world.mark().await?;
    world
        .double_click(&format!("{form}//button[normalize-space(.)='Retry save']"))
        .await?;
    until("the saved review in the API", || {
        let id = results[0].clone();
        let status_of_result = &status_of_result;
        async move {
            let result = status_of_result(id).await?;
            Ok(
                (result["status"] == "reviewed" && result["tags"] == json!(["needs-work"]))
                    .then_some(()),
            )
        }
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "PATCH", "/results/").await? == 1,
        "a double click on Retry save must send one request"
    );

    world
        .goto(&format!(
            "/factories/{project}/experiments/review-queue?experiment={experiment}"
        ))
        .await?;
    world.settled().await?;
    world
        .click(&format!("//input[@aria-label='Select all']"))
        .await?;
    world.block("*/results/*").await?;
    world.click(&button("Mark as reviewed")).await?;
    world.find("//*[@role='alert']").await?;
    anyhow::ensure!(
        status_of_result(results[1].clone()).await?["status"] == "needs-review",
        "a failed bulk review must not change the result"
    );
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Mark as reviewed")).await?;
    until("the bulk review in the API", || {
        let id = results[1].clone();
        let status_of_result = &status_of_result;
        async move { Ok((status_of_result(id).await?["status"] == "complete").then_some(())) }
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(mark, "PATCH", &format!("/results/{}", results[1]))
            .await?
            == 1,
        "a double click on Mark as reviewed must patch each result once"
    );
    Ok(())
}

pub async fn scorers_crud(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/scorers/new"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("s15-name"), "Browser Scorer").await?;
    world
        .fill(&by_id("s15-instructions"), "Judge the answer.")
        .await?;
    world
        .click("//select[@id='s15-provider']/option[@value!='']")
        .await?;
    world
        .click("//select[@id='s15-model']/option[@value!='']")
        .await?;
    world.block("*/api/stored/scorers").await?;
    world.click(&button("Create scorer")).await?;
    world.wait_text("Create outcome unknown").await?;
    anyhow::ensure!(
        status_of(world, "/api/stored/scorers/browser-scorer?status=draft").await? == 404,
        "a blocked create must not store the scorer"
    );
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Retry create")).await?;
    world.wait_path("/scorers/browser-scorer").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/stored/scorers").await? == 1,
        "a double click on Retry create must send one request"
    );
    let stored = ok(
        world,
        "GET",
        "/api/stored/scorers/browser-scorer?status=draft",
        None,
    )
    .await?;
    anyhow::ensure!(
        stored["name"] == "Browser Scorer",
        "stored scorer differs: {stored}"
    );

    world
        .goto(&format!("/factories/{project}/scorers/browser-scorer/edit"))
        .await?;
    world.settled().await?;
    world
        .fill(&by_id("s15-instructions"), "Judge the answer strictly.")
        .await?;
    world.block("*/api/stored/scorers/browser-scorer").await?;
    world.click(&button("Save")).await?;
    world.wait_text("Save outcome unknown").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Save")).await?;
    until("the saved draft in the API", || async move {
        let draft = ok(
            world,
            "GET",
            "/api/stored/scorers/browser-scorer?status=draft",
            None,
        )
        .await?;
        Ok((draft["instructions"] == "Judge the answer strictly.").then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(mark, "PATCH", "/api/stored/scorers/browser-scorer")
            .await?
            == 1,
        "a double click on Save must send one request"
    );

    let versions = ok(
        world,
        "GET",
        "/api/stored/scorers/browser-scorer/versions",
        None,
    )
    .await?;
    let first = versions["versions"]
        .as_array()
        .and_then(|all| all.last())
        .and_then(|v| v["id"].as_str())
        .ok_or_else(|| anyhow::anyhow!("scorer has no versions: {versions}"))?
        .to_owned();
    world
        .goto(&format!(
            "/factories/{project}/scorers/browser-scorer/edit?versionId={first}"
        ))
        .await?;
    world.settled().await?;
    world.block("*/activate").await?;
    world.click(&button("Publish this version")).await?;
    world.wait_text("Failed to publish version").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Publish this version")).await?;
    until("the published version", || {
        let first = first.clone();
        async move {
            let scorer = ok(
                world,
                "GET",
                "/api/stored/scorers/browser-scorer?status=draft",
                None,
            )
            .await?;
            Ok((scorer["activeVersionId"] == first.as_str()).then_some(()))
        }
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/activate").await? == 1,
        "a double click on Publish this version must send one request"
    );
    Ok(())
}
