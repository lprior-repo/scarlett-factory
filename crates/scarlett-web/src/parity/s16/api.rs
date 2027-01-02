use super::api_transport::{LoadError, delete, delete_with_body, encode, get, patch, post};
use super::models::*;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn root(parts: &[&str]) -> String {
    format!(
        "/api/{}",
        parts
            .iter()
            .map(|part| encode(part))
            .collect::<Vec<_>>()
            .join("/")
    )
}

fn dataset_root(id: &str) -> String {
    root(&["datasets", id])
}

fn experiment_root(dataset: &str, experiment: &str) -> String {
    format!(
        "{}/experiments/{}",
        dataset_root(dataset),
        encode(experiment)
    )
}

fn query(values: &[(&str, String)]) -> String {
    values
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub async fn list_datasets(
    project_id: &str,
    page: i64,
    per_page: i64,
    filters: &[(&str, String)],
) -> Result<DatasetPage, LoadError> {
    let mut values = vec![
        ("page", page.to_string()),
        ("perPage", per_page.to_string()),
    ];
    values.extend_from_slice(filters);
    get(project_id, &format!("/api/datasets?{}", query(&values))).await
}

pub async fn all_datasets(project_id: &str) -> Result<Vec<Dataset>, LoadError> {
    let project_id = project_id.to_owned();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            async move { list_datasets(&project_id, page, 100, &[]).await }
        },
        |page| page.datasets,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn all_datasets_filtered(
    project_id: &str,
    filters: Vec<(&'static str, String)>,
) -> Result<Vec<Dataset>, LoadError> {
    let project_id = project_id.to_owned();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            let filters = filters.clone();
            async move { list_datasets(&project_id, page, 100, &filters).await }
        },
        |page| page.datasets,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn get_dataset(project_id: &str, id: &str) -> Result<Dataset, LoadError> {
    get(project_id, &dataset_root(id)).await
}

pub async fn create_dataset(
    project_id: &str,
    name: &str,
    description: Option<&str>,
) -> Result<Dataset, LoadError> {
    post(
        project_id,
        "/api/datasets",
        &json!({"name":name,"description":description}),
    )
    .await
}

pub async fn update_dataset(
    project_id: &str,
    id: &str,
    body: &impl Serialize,
) -> Result<Dataset, LoadError> {
    patch(project_id, &dataset_root(id), body).await
}

pub async fn delete_dataset(project_id: &str, id: &str) -> Result<(), LoadError> {
    delete(project_id, &dataset_root(id)).await
}

pub async fn list_items(
    project_id: &str,
    dataset: &str,
    page: i64,
    version: Option<i64>,
    search: Option<&str>,
) -> Result<ItemPage, LoadError> {
    let mut values = vec![("page", page.to_string()), ("perPage", "100".to_owned())];
    if let Some(version) = version {
        values.push(("version", version.to_string()));
    }
    if let Some(search) = search.filter(|search| !search.is_empty()) {
        values.push(("search", search.to_owned()));
    }
    get(
        project_id,
        &format!("{}/items?{}", dataset_root(dataset), query(&values)),
    )
    .await
}

pub async fn get_item(
    project_id: &str,
    dataset: &str,
    item: &str,
) -> Result<DatasetItem, LoadError> {
    get(
        project_id,
        &format!("{}/items/{}", dataset_root(dataset), encode(item)),
    )
    .await
}

pub async fn add_item(
    project_id: &str,
    dataset: &str,
    item: &NewItem,
) -> Result<DatasetItem, LoadError> {
    post(
        project_id,
        &format!("{}/items", dataset_root(dataset)),
        item,
    )
    .await
}

pub async fn update_item(
    project_id: &str,
    dataset: &str,
    item: &str,
    body: &impl Serialize,
) -> Result<DatasetItem, LoadError> {
    patch(
        project_id,
        &format!("{}/items/{}", dataset_root(dataset), encode(item)),
        body,
    )
    .await
}

pub async fn delete_item(project_id: &str, dataset: &str, item: &str) -> Result<(), LoadError> {
    delete(
        project_id,
        &format!("{}/items/{}", dataset_root(dataset), encode(item)),
    )
    .await
}

pub async fn delete_items(
    project_id: &str,
    dataset: &str,
    items: &[String],
) -> Result<(), LoadError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a> {
        item_ids: &'a [String],
    }
    delete_with_body(
        project_id,
        &format!("{}/items/batch", dataset_root(dataset)),
        &Body { item_ids: items },
    )
    .await
}

pub async fn all_items(
    project_id: &str,
    dataset: &str,
    version: Option<i64>,
) -> Result<Vec<DatasetItem>, LoadError> {
    let project_id = project_id.to_owned();
    let dataset = dataset.to_owned();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            let dataset = dataset.clone();
            async move { list_items(&project_id, &dataset, page, version, None).await }
        },
        |page| page.items,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn item_history(
    project_id: &str,
    dataset: &str,
    item: &str,
) -> Result<Vec<DatasetItem>, LoadError> {
    let page: HistoryPage = get(
        project_id,
        &format!("{}/items/{}/history", dataset_root(dataset), encode(item)),
    )
    .await?;
    Ok(page.history)
}

pub async fn item_version(
    project_id: &str,
    dataset: &str,
    item: &str,
    version: i64,
) -> Result<DatasetItem, LoadError> {
    get(
        project_id,
        &format!(
            "{}/items/{}/versions/{version}",
            dataset_root(dataset),
            encode(item)
        ),
    )
    .await
}

pub async fn dataset_versions(
    project_id: &str,
    dataset: &str,
    page: i64,
) -> Result<VersionPage, LoadError> {
    get(
        project_id,
        &format!("{}/versions?page={page}&perPage=100", dataset_root(dataset)),
    )
    .await
}

pub async fn all_dataset_versions(
    project_id: &str,
    dataset: &str,
) -> Result<Vec<DatasetVersion>, LoadError> {
    let project_id = project_id.to_owned();
    let dataset = dataset.to_owned();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            let dataset = dataset.clone();
            async move { dataset_versions(&project_id, &dataset, page).await }
        },
        |page| page.versions,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn list_experiments(
    project_id: &str,
    page: i64,
    dataset: Option<&str>,
    filters: &[(&str, String)],
) -> Result<ExperimentPage, LoadError> {
    let mut values = vec![("page", page.to_string()), ("perPage", "100".to_owned())];
    values.extend_from_slice(filters);
    let url = if let Some(dataset) = dataset {
        format!("{}/experiments?{}", dataset_root(dataset), query(&values))
    } else {
        format!("/api/experiments?{}", query(&values))
    };
    get(project_id, &url).await
}

pub async fn all_experiments(
    project_id: &str,
    filters: &[(&str, String)],
) -> Result<Vec<Experiment>, LoadError> {
    let project_id = project_id.to_owned();
    let filters = filters.to_vec();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            let filters = filters.clone();
            async move { list_experiments(&project_id, page, None, &filters).await }
        },
        |page| page.experiments,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn get_trace(project_id: &str, id: &str) -> Result<Trace, LoadError> {
    get(
        project_id,
        &format!("/api/observability/traces/{}", encode(id)),
    )
    .await
}

pub async fn get_experiment(project_id: &str, id: &str) -> Result<Experiment, LoadError> {
    get(project_id, &format!("/api/experiments/{}", encode(id))).await
}

pub async fn get_dataset_experiment(
    project_id: &str,
    dataset: &str,
    experiment: &str,
) -> Result<Experiment, LoadError> {
    get(project_id, &experiment_root(dataset, experiment)).await
}

pub async fn create_experiment(
    project_id: &str,
    dataset: &str,
    body: &NewExperiment,
) -> Result<ExperimentSummary, LoadError> {
    post(
        project_id,
        &format!("{}/experiments", dataset_root(dataset)),
        body,
    )
    .await
}

pub async fn update_experiment(
    project_id: &str,
    dataset: &str,
    experiment: &str,
    name: &str,
    description: Option<&str>,
) -> Result<Experiment, LoadError> {
    patch(
        project_id,
        &experiment_root(dataset, experiment),
        &json!({"name":name,"description":description}),
    )
    .await
}

pub async fn delete_experiment(project_id: &str, id: &str) -> Result<(), LoadError> {
    delete(project_id, &format!("/api/experiments/{}", encode(id))).await
}

pub async fn experiment_results(
    project_id: &str,
    dataset: &str,
    experiment: &str,
    page: i64,
    status: Option<&str>,
) -> Result<ResultPage, LoadError> {
    let mut values = vec![("page", page.to_string()), ("perPage", "100".to_string())];
    if let Some(status) = status {
        values.push(("status", status.to_owned()));
    }
    get(
        project_id,
        &format!(
            "{}/results?{}",
            experiment_root(dataset, experiment),
            query(&values)
        ),
    )
    .await
}

pub async fn all_experiment_results(
    project_id: &str,
    dataset: &str,
    experiment: &str,
) -> Result<Vec<ExperimentResult>, LoadError> {
    let project_id = project_id.to_owned();
    let dataset = dataset.to_owned();
    let experiment = experiment.to_owned();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            let dataset = dataset.clone();
            let experiment = experiment.clone();
            async move { experiment_results(&project_id, &dataset, &experiment, page, None).await }
        },
        |page| page.results,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn update_result(
    project_id: &str,
    dataset: &str,
    experiment: &str,
    result: &str,
    body: &impl Serialize,
) -> Result<ExperimentResult, LoadError> {
    patch(
        project_id,
        &format!(
            "{}/results/{}",
            experiment_root(dataset, experiment),
            encode(result)
        ),
        body,
    )
    .await
}

pub async fn review_summary(project_id: &str) -> Result<ReviewSummary, LoadError> {
    get(project_id, "/api/experiments/review-summary").await
}

pub async fn compare(
    project_id: &str,
    dataset: &str,
    ids: &[String],
    baseline: &str,
) -> Result<Comparison, LoadError> {
    post(
        project_id,
        &format!("{}/compare", dataset_root(dataset)),
        &json!({"experimentIds":ids,"baselineId":baseline}),
    )
    .await
}

pub async fn run_scores(project_id: &str, run: &str) -> Result<Vec<Score>, LoadError> {
    let project_id = project_id.to_owned();
    let run = run.to_owned();
    all_pages(
        0,
        |page| {
            let project_id = project_id.clone();
            let run = run.clone();
            async move {
                get::<ScorePage>(
                    &project_id,
                    &format!("/api/scores/run/{}?page={page}&perPage=100", encode(&run)),
                )
                .await
            }
        },
        |page| page.scores,
        |page| page.pagination.has_more,
    )
    .await
}

pub async fn scorers(project_id: &str) -> Result<BTreeMap<String, Value>, LoadError> {
    get(project_id, "/api/scores/scorers").await
}

pub async fn propose_tags(
    project_id: &str,
    body: &impl Serialize,
) -> Result<ProposalPage, LoadError> {
    post(project_id, "/api/datasets/cluster-failures", body).await
}

pub(super) async fn all_pages<T, P, F, Fut, Items, More>(
    mut page: i64,
    mut fetch: F,
    items: Items,
    more: More,
) -> Result<Vec<T>, LoadError>
where
    F: FnMut(i64) -> Fut,
    Fut: Future<Output = Result<P, LoadError>>,
    Items: Fn(P) -> Vec<T>,
    More: Fn(&P) -> bool,
{
    let mut output = Vec::new();
    loop {
        if page >= MAX_LIST_PAGES {
            return Err(LoadError::Failed(format!(
                "Loading exceeded {MAX_LIST_PAGES} pages; refine the filters"
            )));
        }
        let next = fetch(page).await?;
        let has_more = more(&next);
        output.extend(items(next));
        if !has_more {
            return Ok(output);
        }
        page += 1;
    }
}

pub const MAX_LIST_PAGES: i64 = 100;
