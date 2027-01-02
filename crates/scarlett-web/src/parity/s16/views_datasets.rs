use dioxus::prelude::*;
use serde_json::{Map, Value, json};

use super::api;
use super::api_transport::LoadError;
use super::components::{EmptyState, LoadErrorView, status_class};
use super::csv::{CsvTable, default_mapping, parse_csv};
use super::dataset_edit::{DatasetEdits, scorer_options};
use super::dataset_import::JsonImport;
use super::dataset_items::{ItemActions, ItemRows, NewItemForm};
use super::models::{
    Dataset, DatasetItem, DatasetPage, DatasetVersion, ItemPage, NewItem, VersionPage,
};
use super::url::{build_query, first, query_pairs};
use super::{ScreenContext, project_path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CsvField {
    Ignore,
    Input,
    GroundTruth,
    Metadata,
}

impl CsvField {
    pub fn parse(value: &str) -> Self {
        match value {
            "input" => Self::Input,
            "groundTruth" => Self::GroundTruth,
            "metadata" => Self::Metadata,
            _ => Self::Ignore,
        }
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::Input => "input",
            Self::GroundTruth => "groundTruth",
            Self::Metadata => "metadata",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ignore => "Ignore",
            Self::Input => "Input",
            Self::GroundTruth => "Ground Truth",
            Self::Metadata => "Metadata",
        }
    }
}

pub fn initial_csv_fields(table: &CsvTable) -> Vec<CsvField> {
    let defaults = default_mapping(&table.headers);
    table
        .headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            if index == defaults.input {
                CsvField::Input
            } else if defaults.ground_truth == Some(index) {
                CsvField::GroundTruth
            } else if defaults.metadata.contains_key(header) {
                CsvField::Metadata
            } else {
                CsvField::Ignore
            }
        })
        .collect()
}

fn combined(row: &[String], headers: &[String], columns: &[usize]) -> Value {
    if columns.len() == 1 {
        json!(row[columns[0]])
    } else {
        Value::Object(
            columns
                .iter()
                .map(|index| (headers[*index].clone(), json!(row[*index])))
                .collect::<Map<_, _>>(),
        )
    }
}

pub fn csv_items(table: &CsvTable, fields: &[CsvField]) -> Result<Vec<NewItem>, String> {
    if fields.len() != table.headers.len() {
        return Err("Every CSV column needs a mapping.".to_owned());
    }
    let inputs = fields
        .iter()
        .enumerate()
        .filter(|(_, field)| **field == CsvField::Input)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let truths = fields
        .iter()
        .enumerate()
        .filter(|(_, field)| **field == CsvField::GroundTruth)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if inputs.is_empty() {
        return Err("At least one column must be mapped to Input".to_owned());
    }
    table
        .rows
        .iter()
        .map(|row| {
            if row.len() != fields.len() {
                return Err(
                    "Every CSV row must have the same number of columns as the header".to_owned(),
                );
            }
            let metadata = fields
                .iter()
                .enumerate()
                .filter(|(_, field)| **field == CsvField::Metadata)
                .map(|(index, _)| (table.headers[index].clone(), json!(row[index])))
                .collect::<Map<_, _>>();
            Ok(NewItem {
                input: combined(row, &table.headers, &inputs),
                ground_truth: (!truths.is_empty()).then(|| combined(row, &table.headers, &truths)),
                metadata: (!metadata.is_empty()).then(|| metadata.into_iter().collect()),
            })
        })
        .collect()
}

/// Tracks one CSV batch import attempt.
///
/// `uncertain` means the request may already have reached the server, so it
/// blocks a blind re-import that could duplicate rows until the user starts
/// over with a new file selection or dismisses the banner.
#[derive(Clone, Debug, Default, PartialEq)]
struct ImportState {
    error: Option<String>,
    message: Option<String>,
    uncertain: bool,
}

impl ImportState {
    fn reset(&mut self) {
        self.error = None;
        self.message = None;
        self.uncertain = false;
    }

    fn confirmed(&mut self, imported: Option<usize>) {
        self.uncertain = false;
        self.error = None;
        self.message = Some(match imported {
            Some(imported) => format!("Imported {imported} rows"),
            None => "Import committed; refresh the dataset to see the new rows".to_owned(),
        });
    }

    fn unknown_outcome(&mut self, message: &LoadError) {
        self.uncertain = true;
        self.error = Some(format!(
            "Import failed: {message}. The result is unknown. Refresh the dataset and reconcile the rows manually before importing again."
        ));
    }
}

/// Reads the row count out of a confirmed batch-import response.
///
/// The server answers `POST /api/datasets/{id}/items/batch` with
/// `{"count":N,"items":[...]}` (`BatchResponse` in
/// `factory-scarlett-api-datasets-item-writes.rs`), where `count` covers every
/// row the batch resolved, including idempotent replays. `None` means the 2xx
/// body could not be read, which is still a confirmed commit.
fn confirmed_import_count(body: &Value) -> Option<usize> {
    body.get("count")
        .and_then(Value::as_u64)
        .and_then(|count| usize::try_from(count).ok())
        .or_else(|| body.get("items").and_then(Value::as_array).map(Vec::len))
}

pub(super) async fn batch_add_items(
    project_id: &str,
    dataset_id: &str,
    items: &[NewItem],
) -> Result<Option<usize>, LoadError> {
    let body = super::api_transport::post_accepted(
        project_id,
        &format!(
            "/api/datasets/{}/items/batch",
            api_transport_encode(dataset_id)
        ),
        &json!({"items": items}),
    )
    .await?;
    Ok(body.as_ref().and_then(confirmed_import_count))
}

fn context_path(ctx: &ScreenContext, suffix: &str) -> String {
    project_path(&ctx.project_id, suffix)
}

fn with_query(path: &str, ctx: &ScreenContext, changes: &[(&str, Option<&str>)]) -> String {
    let mut query = ctx.query.clone();
    for (key, value) in changes {
        match value {
            Some(value) if !value.is_empty() => {
                query.insert((*key).to_owned(), vec![(*value).to_owned()]);
            }
            _ => {
                query.remove(*key);
            }
        }
    }
    let query = build_query(&query);
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

fn href(ctx: &ScreenContext, suffix: &str) -> String {
    context_path(ctx, suffix)
}

fn positive(value: Option<&str>) -> Option<i64> {
    value
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
}

#[component]
fn ErrorView(error: LoadError, title: String, retry: EventHandler<()>) -> Element {
    rsx! {
        section { class: "parity-error", role: "alert",
            h2 { "{title}" }
            p { "{error}" }
            button { r#type: "button", onclick: move |_| retry.call(()), "Try again" }
        }
    }
}

#[component]
fn Loading(label: String) -> Element {
    rsx! { p { role: "status", aria_label: "{label}", "{label}" } }
}

#[component]
fn JsonBlock(value: Value) -> Element {
    rsx! { pre { class: "parity-json", "{serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())}" } }
}

fn search_matches(value: &str, query: &str) -> bool {
    let value = value.to_lowercase();
    query
        .split_whitespace()
        .all(|term| value.contains(&term.to_lowercase()))
}

pub fn datasets_list(ctx: ScreenContext) -> Element {
    let mut refresh = use_signal(|| 0_u64);
    let mut search = use_signal(|| ctx.first("q").unwrap_or_default().to_owned());
    let mut tag = use_signal(|| ctx.first("tag").unwrap_or_default().to_owned());
    let mut experiment_filter = use_signal(|| ctx.first("experiments").unwrap_or("all").to_owned());
    let mut show_create = use_signal(|| false);
    let mut name = use_signal(String::new);
    let mut create_error = use_signal(|| None::<String>);
    let mut creating = use_signal(|| false);
    let navigator = use_navigator();
    let target_type = ctx.first("targetType").unwrap_or_default().to_owned();
    let target_id = ctx.first("targetId").unwrap_or_default().to_owned();
    let sort = ctx.first("sort").unwrap_or("updatedAt").to_owned();
    let dir = ctx.first("dir").unwrap_or("desc").to_owned();
    let project_id = ctx.project_id.clone();
    let datasets = use_resource({
        let target_type = target_type.clone();
        let target_id = target_id.clone();
        let sort = sort.clone();
        let dir = dir.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let target_type = target_type.clone();
            let target_id = target_id.clone();
            let sort = sort.clone();
            let dir = dir.clone();
            let project_id = project_id.clone();
            async move {
                let mut filters = Vec::new();
                if !target_type.is_empty() {
                    filters.push(("targetType", target_type));
                }
                if !target_id.is_empty() {
                    filters.push(("targetIds", target_id));
                }
                if !sort.is_empty() {
                    filters.push(("orderBy[field]", sort));
                    filters.push((
                        "orderBy[direction]",
                        if dir == "asc" {
                            "ASC".to_owned()
                        } else {
                            "DESC".to_owned()
                        },
                    ));
                }
                let mut output = Vec::new();
                let mut page = 0;
                loop {
                    let next = api::list_datasets(&project_id, page, 20, &filters).await?;
                    let more = next.pagination.has_more;
                    output.extend(next.datasets);
                    if !more {
                        break;
                    }
                    page += 1;
                }
                Ok::<_, LoadError>(output)
            }
        }
    });
    let experiments = use_resource({
        let project_id = ctx.project_id.clone();
        move || {
            let _ = refresh();
            let project_id = project_id.clone();
            async move { api::all_experiments(&project_id, &[]).await }
        }
    });
    let filter_path = context_path(&ctx, "/datasets");
    let datasets_snapshot = datasets.read().clone();
    let experiments_snapshot = experiments.read().clone();
    let experiments_loaded = experiments_snapshot
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned();
    let search_value = search();
    let tag_value = tag();
    let experiment_filter_value = experiment_filter();
    let mut filtered = datasets_snapshot
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|datasets| {
            datasets
                .iter()
                .filter(|dataset| {
                    let search_ok = search_matches(&dataset.name, &search_value);
                    let tag_ok = tag_value.is_empty()
                        || dataset.tags.as_ref().is_some_and(|tags| {
                            tags.iter().any(|candidate| candidate == &tag_value)
                        });
                    let experiment_ok = match experiment_filter_value.as_str() {
                        "with" => experiments_loaded.as_ref().is_some_and(|items| {
                            items.iter().any(|experiment| {
                                experiment.dataset_id.as_deref() == Some(dataset.id.as_str())
                            })
                        }),
                        "without" => experiments_loaded.as_ref().is_some_and(|items| {
                            !items.iter().any(|experiment| {
                                experiment.dataset_id.as_deref() == Some(dataset.id.as_str())
                            })
                        }),
                        _ => true,
                    };
                    search_ok && tag_ok && experiment_ok
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    filtered.sort_by(|a, b| {
        let ordering = if sort == "name" {
            a.name.cmp(&b.name)
        } else {
            a.updated_at.cmp(&b.updated_at)
        };
        if dir == "asc" {
            ordering
        } else {
            ordering.reverse()
        }
    });
    rsx! {
        main { class: "parity-page", "data-testid": "datasets-page",
            header { class: "parity-page-header",
                h1 { "Datasets" }
                button { r#type: "button", onclick: move |_| show_create.set(true), "New dataset" }
            }
            if show_create() {
                div { class: "parity-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "create-dataset-title",
                    h2 { id: "create-dataset-title", "Create new dataset" }
                    p { "Datasets group test cases used to evaluate your agents and workflows." }
                    label { r#for: "create-dataset-name", "Name" }
                    input { id: "create-dataset-name", autofocus: true, required: true, placeholder: "Enter dataset name", value: "{name}", oninput: move |event| name.set(event.value()) }
                    if let Some(error) = create_error() { p { role: "alert", "Failed to create dataset: {error}" } }
                    button { r#type: "button", onclick: move |_| show_create.set(false), "Cancel" }
                    button { r#type: "button", disabled: creating() || name().trim().is_empty(), onclick: {
                        let create_ctx = ctx.clone();
                        let project_id = ctx.project_id.clone();
                        let navigator = navigator.clone();
                        move |_| {
                            if name().trim().is_empty() {
                                create_error.set(Some("Dataset name is required".to_owned()));
                                return;
                            }
                            creating.set(true);
                            create_error.set(None);
                            let name = name().trim().to_owned();
                            let project_id = project_id.clone();
                            let create_ctx = create_ctx.clone();
                            let navigator = navigator.clone();
                            spawn(async move {
                                match api::create_dataset(&project_id, &name, None).await {
                                    Ok(dataset) => {
                                        show_create.set(false);
                                        navigator.push(href(&create_ctx, &format!("/datasets/{}", api_transport_encode(&dataset.id))));
                                    },
                                    Err(error) => create_error.set(Some(error.to_string())),
                                }
                                creating.set(false);
                            });
                        }
                    }, "Create dataset" }
                }
            }
            section { aria_label: "Datasets filters", class: "parity-filters",
                label { r#for: "dataset-search", "Search" }
                input { id: "dataset-search", placeholder: "Filter datasets", value: "{search}", oninput: move |event| search.set(event.value()) }
                label { r#for: "dataset-tag", "Tag" }
                input { id: "dataset-tag", value: "{tag}", oninput: move |event| tag.set(event.value()) }
                label { r#for: "dataset-experiments", "Experiments" }
                select { id: "dataset-experiments", value: "{experiment_filter}", onchange: move |event| experiment_filter.set(event.value()),
                    option { value: "all", "All" }
                    option { value: "with", "With experiments" }
                    option { value: "without", "Without experiments" }
                }
                label { r#for: "dataset-target-type", "Target type" }
                select { id: "dataset-target-type", value: "{target_type}", onchange: {
                    let path = filter_path.clone();
                    let ctx = ctx.clone();
                    let navigator = navigator.clone();
                    move |event| {
                        let value = event.value();
                        navigator.push(with_query(&path, &ctx, &[("targetType", Some(&value)), ("targetId", None)]));
                    }
                },
                    option { value: "", "All target types" }
                    option { value: "agent", "Agent" }
                    option { value: "workflow", "Workflow" }
                    option { value: "scorer", "Scorer" }
                    option { value: "processor", "Processor" }
                }
                if !target_type.is_empty() {
                    label { r#for: "dataset-target-id", "Target" }
                    input { id: "dataset-target-id", value: "{target_id}", onchange: {
                        let path = filter_path.clone();
                        let ctx = ctx.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            navigator.push(with_query(&path, &ctx, &[("targetId", Some(&value))]));
                        }
                    } }
                }
            }
            match &datasets_snapshot {
                Some(Ok(_)) => rsx! {
                    table { class: "parity-table",
                        thead { tr {
                            th { aria_sort: if sort == "name" { if dir == "asc" { "ascending" } else { "descending" } } else { "none" },
                                button { r#type: "button", onclick: {
                                    let path = filter_path.clone();
                                    let ctx = ctx.clone();
                                    let sort = sort.clone();
                                    let dir = dir.clone();
                                    let navigator = navigator.clone();
                                    move |_| {
                                        let next_dir = if sort == "name" && dir == "asc" { "desc" } else { "asc" };
                                        navigator.push(with_query(&path, &ctx, &[("sort", Some("name")), ("dir", Some(next_dir))]));
                                    }
                                }, "Name" }
                            }
                            th { "Tags" }
                            th { "Version" }
                            th { aria_sort: if sort == "updatedAt" { if dir == "asc" { "ascending" } else { "descending" } } else { "none" },
                                button { r#type: "button", onclick: {
                                    let path = filter_path.clone();
                                    let ctx = ctx.clone();
                                    let sort = sort.clone();
                                    let dir = dir.clone();
                                    let navigator = navigator.clone();
                                    move |_| {
                                        let next_dir = if sort == "updatedAt" && dir == "asc" { "desc" } else { "asc" };
                                        navigator.push(with_query(&path, &ctx, &[("sort", Some("updatedAt")), ("dir", Some(next_dir))]));
                                    }
                                }, "Last Updated" }
                            }
                            th { "Experiments" }
                        } }
                        tbody {
                            for dataset in &filtered {
                                tr { key: "{dataset.id}",
                                    td { Link { to: href(&ctx, &format!("/datasets/{}", api_transport_encode(&dataset.id))), "{dataset.name}" } }
                                    td { "{dataset.tags.as_ref().map(|tags| tags.join(\", \")).unwrap_or_else(|| \"—\".to_owned())}" }
                                    td { "v{dataset.version}" }
                                    td { "{dataset.updated_at}" }
                                    td { ExperimentSummary { dataset_id: dataset.id.clone(), experiments: experiments_loaded.clone() } }
                                }
                            }
                        }
                    }
                    if filtered.is_empty() { EmptyState { message: "No datasets match your filters".to_owned() } }
                },
                Some(Err(error)) => rsx! { ErrorView { error: error.clone(), title: "Failed to load datasets".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading datasets".to_owned() } },
            }
            if let Some(Err(error)) = &experiments_snapshot {
                ErrorView { error: error.clone(), title: "Failed to load experiments".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } }
            }
        }
    }
}

fn api_transport_encode(value: &str) -> String {
    super::api_transport::encode(value)
}

#[component]
fn ExperimentSummary(
    dataset_id: String,
    experiments: Option<Vec<super::models::Experiment>>,
) -> Element {
    let Some(experiments) = experiments else {
        return rsx! { span { role: "status", "Loading experiments" } };
    };
    let mut relevant = experiments
        .iter()
        .filter(|experiment| experiment.dataset_id.as_deref() == Some(dataset_id.as_str()))
        .peekable();
    if relevant.peek().is_none() {
        return rsx! {};
    }
    let relevant = relevant.collect::<Vec<_>>();
    let complete = relevant
        .iter()
        .filter(|experiment| experiment.status == "completed")
        .count();
    let percent = (complete * 100 / relevant.len()) as i64;
    let target = format!("/experiments?dataset={}", api_transport_encode(&dataset_id));
    rsx! { Link { to: target, "{relevant.len()} ({percent}%)" } }
}

pub fn dataset_detail(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let version = positive(ctx.first("version"));
    let mut refresh = use_signal(|| 0_u64);
    let mut show_create = use_signal(|| false);
    let mut search = use_signal(|| ctx.first("q").unwrap_or_default().to_owned());
    let mut csv_table = use_signal(|| None::<CsvTable>);
    let mut csv_fields = use_signal(Vec::<CsvField>::new);
    let mut import = use_signal(ImportState::default);
    let navigator = use_navigator();
    let id = dataset_id.clone();
    let project_id = ctx.project_id.clone();
    let detail = use_resource({
        let id = id.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let id = id.clone();
            let project_id = project_id.clone();
            async move {
                let dataset = api::get_dataset(&project_id, &id).await?;
                let mut items = Vec::new();
                let mut page = 0;
                loop {
                    let next = api::list_items(&project_id, &id, page, version, None).await?;
                    let more = next.pagination.has_more;
                    items.extend(next.items);
                    if !more {
                        break;
                    }
                    page += 1;
                }
                Ok::<_, LoadError>((dataset, items))
            }
        }
    });
    let detail_snapshot = detail.read().clone();
    let selected_item = ctx.item_id.clone().and_then(|item_id| {
        detail_snapshot
            .as_ref()
            .and_then(|result| result.as_ref().ok())?
            .1
            .iter()
            .find(|item| item.id == item_id)
            .cloned()
    });
    let detail_path = context_path(
        &ctx,
        &format!("/datasets/{}", api_transport_encode(&dataset_id)),
    );
    rsx! {
        main { class: "parity-page", "data-testid": "dataset-detail-page",
            match &detail_snapshot {
                Some(Ok((dataset, items))) => rsx! {
                    header { class: "parity-page-header",
                        h1 { "{dataset.name}" }
                        Link { to: href(&ctx, "/experiments"), "Experiments" }
                        Link { to: href(&ctx, &format!("/datasets/{}/edit", api_transport_encode(&dataset.id))), "Edit dataset" }
                        Link { to: href(&ctx, &format!("/datasets/{}/versions", api_transport_encode(&dataset.id))), "Versions" }
                    }
                    p { "{dataset.description.as_deref().unwrap_or(\"\")}" }
                    section { aria_label: "Dataset items",
                        h2 { "Items" }
                        label { r#for: "dataset-item-search", "Search items" }
                        input { id: "dataset-item-search", placeholder: "Search items", value: "{search}", oninput: move |event| search.set(event.value()) }
                        label { r#for: "dataset-version", "Version" }
                        select { id: "dataset-version", value: version.map(|value| value.to_string()).unwrap_or_default(), onchange: {
                            let detail_path = detail_path.clone();
                            let ctx = ctx.clone();
                            let navigator = navigator.clone();
                            move |event| {
                            let value = event.value();
                            navigator.push(with_query(&detail_path, &ctx, &[("version", Some(&value))]));
                        } },
                            option { value: "", "Latest" }
                            if let Some(version) = version { option { value: "{version}", "v{version}" } }
                        }
                        if let Some(selected) = version.filter(|selected| *selected < dataset.version) {
                            p { role: "status", "You are seeing v{selected}, which is an older version of the dataset" }
                            Link { to: detail_path.clone(), "Return to latest" }
                        }
                        ItemRows {
                            ctx: ctx.clone(),
                            items: items.clone(),
                            search: search(),
                            latest: version.is_none() || version == Some(dataset.version),
                            refresh,
                        }
                    }
                    if version.is_none() || version == Some(dataset.version) {
                        button { r#type: "button", onclick: move |_| show_create.set(!show_create()), "New item" }
                        if *show_create.read() {
                            NewItemForm {
                                project_id: ctx.project_id.clone(),
                                dataset_id: dataset.id.clone(),
                                on_created: move |()| {
                                    show_create.set(false);
                                    *refresh.write() += 1;
                                },
                            }
                        }
                        CsvImport { project_id: ctx.project_id.clone(), dataset_id: dataset.id.clone(), table: csv_table, fields: csv_fields, import, refresh }
                        JsonImport {
                            project_id: ctx.project_id.clone(),
                            dataset_id: dataset.id.clone(),
                            on_imported: move |()| *refresh.write() += 1,
                        }
                    }
                },
                Some(Err(error)) => rsx! { ErrorView { error: error.clone(), title: "Failed to load dataset".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading dataset".to_owned() } },
            }
            if let Some(item) = selected_item {
                aside { aria_label: "Dataset item", class: "parity-drawer",
                    h2 { "Dataset item" }
                    Link { to: href(&ctx.clone(), &format!("/datasets/{}/items/{}/versions", api_transport_encode(&dataset_id), api_transport_encode(&item.id))), "Item versions" }
                    JsonValue { label: "Input", value: item.input.clone() }
                    JsonValue { label: "Ground Truth", value: item.ground_truth.clone().unwrap_or(Value::Null) }
                    JsonValue { label: "Metadata", value: item.metadata.clone().map(|value| json!(value)).unwrap_or(Value::Null) }
                    ItemActions {
                        context: ctx.clone(),
                        item,
                        latest: version.is_none(),
                        on_deleted: move |()| *refresh.write() += 1,
                    }
                    Link { to: detail_path.clone(), "Close" }
                }
            }
        }
    }
}

#[component]
fn JsonValue(label: String, value: Value) -> Element {
    rsx! { section { h3 { "{label}" }, pre { "{serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())}" } } }
}

#[component]
fn CsvImport(
    project_id: String,
    dataset_id: String,
    mut table: Signal<Option<CsvTable>>,
    mut fields: Signal<Vec<CsvField>>,
    mut import: Signal<ImportState>,
    mut refresh: Signal<u64>,
) -> Element {
    let mut importing = use_signal(|| false);
    let parsed = table.read().clone();
    rsx! {
        section { class: "parity-panel", aria_labelledby: "csv-import-title",
            h2 { id: "csv-import-title", "Import CSV" }
            p { id: "csv-map-help", "Map each column using its keyboard-accessible select. Multiple Input or Ground Truth columns become objects keyed by column name." }
            label { r#for: "dataset-csv-file", "CSV file" }
            input { id: "dataset-csv-file", r#type: "file", accept: ".csv,text/csv", aria_describedby: "csv-map-help", onchange: move |event: FormEvent| async move {
                import.write().reset();
                let Some(file) = event.files().into_iter().next() else {
                    table.set(None);
                    import.write().error = Some("Choose a CSV file to import.".to_owned());
                    return;
                };
                match file.read_string().await {
                    Ok(text) => match parse_csv(&text) {
                        Ok(parsed) => { fields.set(initial_csv_fields(&parsed)); table.set(Some(parsed)); },
                        Err(message) => { table.set(None); import.write().error = Some(message); },
                    },
                    Err(message) => { table.set(None); import.write().error = Some(format!("Could not read the file: {message}")); },
                }
            } }
            if let Some(parsed) = parsed {
                div { class: "csv-column-mapping", role: "group", aria_label: "Map Columns",
                    for (index, header) in parsed.headers.iter().enumerate() {
                        div { key: "{header}",
                            label { r#for: "csv-map-{index}", "{header}" }
                            select { id: "csv-map-{index}", value: fields.read().get(index).copied().unwrap_or(CsvField::Ignore).value(), onchange: move |event| {
                                fields.write()[index] = CsvField::parse(&event.value());
                                import.write().error = None;
                            },
                                option { value: "ignore", "Ignore" }
                                option { value: "input", "Input" }
                                option { value: "groundTruth", "Ground Truth" }
                                option { value: "metadata", "Metadata" }
                            }
                        }
                    }
                }
                p { role: "status", "Preview Data: {parsed.rows.len()} rows" }
                button { r#type: "button", disabled: importing() || import.read().uncertain, onclick: {
                    let parsed = parsed.clone();
                    move |_| {
                        importing.set(true);
                        import.write().reset();
                        let items = csv_items(&parsed, &fields());
                        let project_id = project_id.clone();
                        let dataset_id = dataset_id.clone();
                        spawn(async move {
                            match items {
                                Err(message) => import.write().error = Some(message),
                                Ok(items) => {
                                    match batch_add_items(&project_id, &dataset_id, &items).await {
                                        Ok(imported) => {
                                            import.write().confirmed(imported);
                                            *refresh.write() += 1;
                                        },
                                        Err(message) => import.write().unknown_outcome(&message),
                                    }
                                },
                            }
                            importing.set(false);
                        });
                    }
                }, "Import {parsed.rows.len()} rows" }
            }
            if let Some(message) = import.read().error.clone() {
                div { role: "alert",
                    p { "{message}" }
                    button { r#type: "button", disabled: importing(), onclick: move |_| import.write().reset(), "Dismiss" }
                }
            }
            if let Some(message) = import.read().message.clone() { p { role: "status", "{message}" } }
        }
    }
}

pub fn dataset_edit(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let mut refresh = use_signal(|| 0_u64);
    let mut edits = use_signal(|| DatasetEdits::default());
    let mut initialized_for = use_signal(|| None::<String>);
    let scorers = use_resource({
        let project_id = ctx.project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move { api::scorers(&project_id).await }
        }
    });
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let navigator = use_navigator();
    let id = dataset_id.clone();
    let project_id = ctx.project_id.clone();
    let dataset = use_resource({
        let id = id.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let id = id.clone();
            let project_id = project_id.clone();
            async move { api::get_dataset(&project_id, &id).await }
        }
    });
    if let Some(Ok(dataset)) = &*dataset.read() {
        if initialized_for() != Some(dataset.id.clone()) {
            edits.set(DatasetEdits::from_dataset(dataset));
            initialized_for.set(Some(dataset.id.clone()));
        }
    }
    let destination = href(
        &ctx,
        &format!("/datasets/{}", api_transport_encode(&dataset_id)),
    );
    let dataset_snapshot = dataset.read().clone();
    rsx! {
        main { class: "parity-page", "data-testid": "dataset-edit-page",
            h1 { "Edit dataset" }
            Link { to: destination.clone(), "Cancel" }
            match &dataset_snapshot {
                Some(Ok(dataset)) => rsx! {
                    form { onsubmit: {
                        let dataset_id = dataset.id.clone();
                        let project_id = ctx.project_id.clone();
                        move |event| {
                        event.prevent_default();
                        let body = edits.read().patch(dataset);
                        let body = match body {
                            Ok(body) => body,
                            Err(message) => {
                                error.set(Some(message));
                                return;
                            }
                        };
                        if body.as_object().is_some_and(Map::is_empty) {
                            navigator.push(destination.clone());
                            return;
                        }
                        saving.set(true);
                        error.set(None);
                        let id = dataset_id.clone();
                        let navigator = navigator.clone();
                        let destination = destination.clone();
                        let project_id = project_id.clone();
                        spawn(async move {
                            match api::update_dataset(&project_id, &id, &body).await {
                                Ok(_) => { navigator.push(destination); }
                                Err(message) => { error.set(Some(format!("Failed to update dataset: {message}"))); }
                            }
                            saving.set(false);
                        });
                    } },
                        label { r#for: "edit-dataset-name", "Name" }
                        input {
                            id: "edit-dataset-name",
                            required: true,
                            placeholder: "Enter dataset name",
                            value: edits.read().name.clone(),
                            oninput: move |event| edits.write().name = event.value(),
                        }
                        label { r#for: "edit-dataset-description", "Description" }
                        textarea {
                            id: "edit-dataset-description",
                            placeholder: "Enter dataset description (optional)",
                            value: edits.read().description.clone(),
                            oninput: move |event| edits.write().description = event.value(),
                        }
                        SchemaEditor {
                            id: "edit-dataset-input-schema",
                            label: "Input schema",
                            value: edits.read().input_schema.clone(),
                            oninput: move |value| edits.write().input_schema = value,
                        }
                        SchemaEditor {
                            id: "edit-dataset-ground-truth-schema",
                            label: "Ground truth schema",
                            value: edits.read().ground_truth_schema.clone(),
                            oninput: move |value| edits.write().ground_truth_schema = value,
                        }
                        SchemaEditor {
                            id: "edit-dataset-request-context-schema",
                            label: "Request context schema",
                            value: edits.read().request_context_schema.clone(),
                            oninput: move |value| edits.write().request_context_schema = value,
                        }
                        fieldset {
                            legend { "Scorers" }
                            match &*scorers.read() {
                                Some(Ok(registry)) => rsx! {
                                    for (id, label) in scorer_options(registry) {
                                        label { r#for: "dataset-scorer-{id}",
                                            input {
                                                id: "dataset-scorer-{id}",
                                                r#type: "checkbox",
                                                checked: edits.read().scorer_ids.contains(&id),
                                                onchange: move |_| {
                                                    let mut edits = edits.write();
                                                    if edits.scorer_ids.contains(&id) {
                                                        edits.scorer_ids.retain(|candidate| candidate != &id);
                                                    } else {
                                                        edits.scorer_ids.push(id.clone());
                                                    }
                                                },
                                            }
                                            "{label}"
                                        }
                                    }
                                },
                                Some(Err(failure)) => rsx! {
                                    p { class: "parity-error", role: "alert", "Failed to load scorers: {failure}" }
                                    button { r#type: "button", onclick: move |_| scorers.restart(), "Retry scorers" }
                                },
                                None => rsx! { p { role: "status", "Loading scorers…" } },
                            }
                        }
                        button { r#type: "submit", disabled: saving(), "Save changes" }
                    }
                },
                    Some(Err(message)) => rsx! { ErrorView { error: message.clone(), title: "Failed to load dataset".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading dataset".to_owned() } },
            }
            if let Some(message) = error() { p { role: "alert", "{message}" } }
        }
    }
}

#[component]
fn SchemaEditor(
    id: String,
    label: String,
    value: String,
    oninput: EventHandler<String>,
) -> Element {
    rsx! {
        label { r#for: "{id}", "{label} (JSON object; leave empty to clear)" }
        textarea {
            id: "{id}",
            value: "{value}",
            oninput: move |event| oninput.call(event.value()),
        }
    }
}

pub fn item_versions(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let item_id = ctx.item_id.clone().unwrap_or_default();
    let selected = positive(ctx.first("version"));
    let compare = positive(ctx.first("compare"));
    let diff = ctx.first("view") == Some("diff");
    let mut refresh = use_signal(|| 0_u64);
    let navigator = use_navigator();
    let dataset = dataset_id.clone();
    let item = item_id.clone();
    let project_id = ctx.project_id.clone();
    let history = use_resource({
        let dataset = dataset.clone();
        let item = item.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let dataset = dataset.clone();
            let item = item.clone();
            let project_id = project_id.clone();
            async move { api::item_history(&project_id, &dataset, &item).await }
        }
    });
    let left = history
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|history| {
            selected
                .and_then(|version| history.iter().find(|item| item.dataset_version == version))
                .or_else(|| history.iter().max_by_key(|item| item.dataset_version))
        })
        .cloned();
    let left_number = left.as_ref().map(|item| item.dataset_version);
    let right_dataset = dataset_id.clone();
    let right_item = item_id.clone();
    let right_project_id = ctx.project_id.clone();
    let right = use_resource({
        let right_dataset = right_dataset.clone();
        let right_item = right_item.clone();
        let right_project_id = right_project_id.clone();
        move || {
            let _ = refresh();
            let compare = compare;
            let right_dataset = right_dataset.clone();
            let right_item = right_item.clone();
            let right_project_id = right_project_id.clone();
            async move {
                match compare {
                    Some(version) => {
                        api::item_version(&right_project_id, &right_dataset, &right_item, version)
                            .await
                            .map(Some)
                    }
                    None => Ok(None),
                }
            }
        }
    });
    let path = context_path(
        &ctx,
        &format!(
            "/datasets/{}/items/{}/versions",
            api_transport_encode(&dataset_id),
            api_transport_encode(&item_id)
        ),
    );
    let update_ctx = ctx.clone();
    let update_path = path.clone();
    let history_snapshot = history.read().clone();
    let right_snapshot = right.read().clone();
    rsx! {
        main { class: "parity-page", "data-testid": "item-versions-page",
            h1 { "Item Version History" }
            Link { to: href(&ctx, &format!("/datasets/{}", api_transport_encode(&dataset_id))), "Back to dataset" }
            match &history_snapshot {
                Some(Ok(history)) => rsx! {
                    div { class: "version-pickers",
                        label { r#for: "item-version", "Version" }
                        select { id: "item-version", aria_label: "Version", value: left_number.map(|value| value.to_string()).unwrap_or_default(), onchange: {
                            let update_path = update_path.clone();
                            let update_ctx = update_ctx.clone();
                            let navigator = navigator.clone();
                            move |event| {
                            let value = event.value();
                            navigator.push(with_query(&update_path, &update_ctx, &[("version", Some(&value))]));
                        } },
                            option { value: "", "Select version" }
                            for version in history { option { key: "{version.dataset_version}", value: "{version.dataset_version}", "v. {version.dataset_version}" } }
                        }
                        label { r#for: "item-compare", "Compare version" }
                        select { id: "item-compare", aria_label: "Compare version", value: compare.map(|value| value.to_string()).unwrap_or_default(), onchange: {
                            let update_path = update_path.clone();
                            let update_ctx = update_ctx.clone();
                            let navigator = navigator.clone();
                            move |event| {
                            let value = event.value();
                            navigator.push(with_query(&update_path, &update_ctx, &[("compare", Some(&value))]));
                        } },
                            option { value: "", "Select a version to compare" }
                            for version in history.iter() {
                                option { key: "{version.dataset_version}", value: "{version.dataset_version}", disabled: Some(version.dataset_version) == left_number, "v. {version.dataset_version}" }
                            }
                        }
                    }
                    if compare.is_some() {
                        button { r#type: "button", aria_pressed: diff.to_string(), onclick: {
                            let update_path = update_path.clone();
                            let update_ctx = update_ctx.clone();
                            let navigator = navigator.clone();
                            move |_| {
                            navigator.push(with_query(&update_path, &update_ctx, &[("view", if diff { None } else { Some("diff") })]));
                        } }, if diff { "Default view" } else { "Diff view" } }
                    }
                    div { class: "version-columns",
                        VersionDetails { title: "Version", item: left.clone(), other: right_snapshot.as_ref().and_then(|result| result.as_ref().ok()).cloned().flatten(), diff }
                        match (compare, &right_snapshot) {
                            (None, _) => rsx! { section { h2 { "No version selected" }, p { "Pick a version above to compare it with the one on the left." } } },
                            (Some(version), Some(Ok(None))) => rsx! { EmptyState { message: format!("Version {version} not found") } },
                            (Some(version), Some(Ok(Some(item)))) => rsx! { VersionDetails { title: format!("Version {version}"), item: Some(item.clone()), other: left.clone(), diff } },
                            (Some(_), Some(Err(message))) => rsx! { ErrorView { error: message.clone(), title: "Failed to load item version".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                            (Some(_), None) => rsx! { Loading { label: "Loading version".to_owned() } },
                        }
                    }
                },
                Some(Err(message)) => rsx! { ErrorView { error: message.clone(), title: "Failed to load item versions".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading versions...".to_owned() } },
            }
        }
    }
}

#[component]
fn VersionDetails(
    title: String,
    item: Option<DatasetItem>,
    other: Option<DatasetItem>,
    diff: bool,
) -> Element {
    let Some(item) = item else {
        return rsx! { section { h2 { "{title}" }, EmptyState { message: "Item data not available".to_owned() } } };
    };
    rsx! {
        section { class: "parity-panel",
            h2 { "{title}" }
            p { "v. {item.dataset_version}" }
            JsonValue { label: "Input", value: item.input.clone() }
            JsonValue { label: "Ground Truth", value: item.ground_truth.clone().unwrap_or(Value::Null) }
            JsonValue { label: "Metadata", value: item.metadata.clone().map(|value| json!(value)).unwrap_or(Value::Null) }
            if diff {
                if let Some(other) = other {
                    if item.input != other.input { p { class: "diff-changed", "Input changed" } }
                    if item.ground_truth != other.ground_truth { p { class: "diff-changed", "Ground Truth changed" } }
                    if item.metadata != other.metadata { p { class: "diff-changed", "Metadata changed" } }
                }
            }
        }
    }
}

pub fn dataset_versions(ctx: ScreenContext) -> Element {
    let dataset_id = ctx.dataset_id.clone().unwrap_or_default();
    let ids = ctx
        .first("ids")
        .unwrap_or_default()
        .split(',')
        .filter_map(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .take(2)
        .collect::<Vec<_>>();
    let mut refresh = use_signal(|| 0_u64);
    let navigator = use_navigator();
    let id = dataset_id.clone();
    let project_id = ctx.project_id.clone();
    let dataset = use_resource({
        let id = id.clone();
        let project_id = project_id.clone();
        move || {
            let _ = refresh();
            let id = id.clone();
            let project_id = project_id.clone();
            async move {
                let dataset = api::get_dataset(&project_id, &id).await?;
                let versions = api::all_dataset_versions(&project_id, &id).await?;
                Ok::<_, LoadError>((dataset, versions))
            }
        }
    });
    let left_id = dataset_id.clone();
    let right_id = dataset_id.clone();
    let left_project_id = ctx.project_id.clone();
    let right_project_id = ctx.project_id.clone();
    let left_version = ids.first().copied();
    let right_version = ids.get(1).copied();
    let left = use_resource({
        let left_id = left_id.clone();
        let left_project_id = left_project_id.clone();
        move || {
            let _ = refresh();
            let version = left_version;
            let left_id = left_id.clone();
            let left_project_id = left_project_id.clone();
            async move {
                match version {
                    Some(version) => load_version_items(&left_project_id, &left_id, version)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
        }
    });
    let right = use_resource({
        let right_id = right_id.clone();
        let right_project_id = right_project_id.clone();
        move || {
            let _ = refresh();
            let version = right_version;
            let right_id = right_id.clone();
            let right_project_id = right_project_id.clone();
            async move {
                match version {
                    Some(version) => load_version_items(&right_project_id, &right_id, version)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
        }
    });
    let path = context_path(
        &ctx,
        &format!("/datasets/{}/versions", api_transport_encode(&dataset_id)),
    );
    let update_ctx = ctx.clone();
    rsx! {
        main { class: "parity-page", "data-testid": "dataset-versions-page",
            h1 { "Versions" }
            Link { to: href(&ctx, &format!("/datasets/{}", api_transport_encode(&dataset_id))), "Back to dataset" }
            match &*dataset.read() {
                Some(Ok((dataset, versions))) => rsx! {
                    h2 { "Comparing {ids.len()} versions of {dataset.name}" }
                    div { class: "version-pickers",
                        VersionSelect { id: "dataset-version-a", label: "Version A", versions: versions.clone(), selected: left_version, other: right_version, slot: 0, path: path.clone(), ctx: update_ctx.clone() }
                        VersionSelect { id: "dataset-version-b", label: "Version B", versions: versions.clone(), selected: right_version, other: left_version, slot: 1, path: path.clone(), ctx: update_ctx.clone() }
                    }
                    if ids.len() < 2 {
                        EmptyState { message: "Select at least two versions to compare.".to_owned() }
                    } else if let (Some(left_version), Some(right_version)) = (left_version, right_version) {
                        VersionComparison { ctx: ctx.clone(), left: left_version, right: right_version, left_items: left.read().clone(), right_items: right.read().clone(), retry: move |_| refresh += 1 }
                    }
                },
                Some(Err(message)) => rsx! { ErrorView { error: message.clone(), title: "Could not load the versions.".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading versions...".to_owned() } },
            }
        }
    }
}

async fn load_version_items(
    project_id: &str,
    dataset: &str,
    version: i64,
) -> Result<Vec<DatasetItem>, LoadError> {
    let mut items = Vec::new();
    let mut page = 0;
    loop {
        let next = api::list_items(project_id, dataset, page, Some(version), None).await?;
        let more = next.pagination.has_more;
        items.extend(next.items);
        if !more {
            return Ok(items);
        }
        page += 1;
    }
}

#[component]
fn VersionSelect(
    id: String,
    label: String,
    versions: Vec<DatasetVersion>,
    selected: Option<i64>,
    other: Option<i64>,
    slot: usize,
    path: String,
    ctx: ScreenContext,
) -> Element {
    let navigator = use_navigator();
    rsx! {
        label { r#for: "{id}", "{label}" }
        select { id: "{id}", aria_label: "{label}", value: selected.map(|value| value.to_string()).unwrap_or_default(), onchange: move |event| {
            let mut ids = [selected, other];
            ids[slot] = positive(Some(&event.value()));
            let value = ids.iter().flatten().map(i64::to_string).collect::<Vec<_>>().join(",");
            let path = path.clone();
            let ctx = ctx.clone();
            navigator.replace(with_query(&path, &ctx, &[("ids", Some(&value))]));
        },
            option { value: "", "Select version" }
            for version in versions { option { key: "{version.version}", value: "{version.version}", "v{version.version}" } }
        }
    }
}

#[component]
fn VersionComparison(
    ctx: ScreenContext,
    left: i64,
    right: i64,
    left_items: Option<Result<Option<Vec<DatasetItem>>, LoadError>>,
    right_items: Option<Result<Option<Vec<DatasetItem>>, LoadError>>,
    retry: EventHandler<()>,
) -> Element {
    if let Some(Err(error)) = left_items.as_ref() {
        return rsx! { ErrorView { error: error.clone(), title: "Failed to load items".to_owned(), retry } };
    }
    if let Some(Err(error)) = right_items.as_ref() {
        return rsx! { ErrorView { error: error.clone(), title: "Failed to load items".to_owned(), retry } };
    }
    let (Some(Ok(Some(left_items))), Some(Ok(Some(right_items)))) = (left_items, right_items)
    else {
        return rsx! { Loading { label: "Loading items".to_owned() } };
    };
    let mut ids = left_items
        .iter()
        .chain(right_items.iter())
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    rsx! {
        table { class: "parity-table",
            thead { tr { th { "ID" }, th { "Version A" }, th { "Version B" }, th { "Status" } } }
            tbody { for id in ids {
                {
                    let a = left_items.iter().find(|item| item.id == id);
                    let b = right_items.iter().find(|item| item.id == id);
                    let status = match (a, b) {
                        (Some(a), Some(b)) if a.dataset_version == b.dataset_version => "Same in both versions",
                        (Some(_), Some(_)) => "Changed in this version",
                        (Some(_), None) if left > right => "Added in this version",
                        (Some(_), None) => "Not present in this version",
                        (None, Some(_)) if right > left => "Added in this version",
                        (None, Some(_)) => "Deleted in this version",
                        (None, None) => "",
                    };
                    rsx! { tr { key: "{id}",
                        td { "{id}" }
                        td { "{a.map(|item| item.dataset_version.to_string()).unwrap_or_default()}" }
                        td { "{b.map(|item| item.dataset_version.to_string()).unwrap_or_default()}" }
                        td { "{status}" }
                    } }
                }
            } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_mapping_is_per_column_and_supports_multiple_inputs() {
        let table = parse_csv("question,context,answer,source,ignored\nq,c,a,s,x\n").unwrap();
        let mut fields = initial_csv_fields(&table);
        fields[1] = CsvField::Input;
        fields[2] = CsvField::GroundTruth;
        fields[3] = CsvField::Metadata;
        fields[4] = CsvField::Ignore;
        let items = csv_items(&table, &fields).unwrap();
        assert_eq!(items[0].input, json!({"question":"q","context":"c"}));
        assert_eq!(items[0].ground_truth, Some(json!("a")));
        assert_eq!(
            items[0].metadata.as_ref().unwrap().get("source"),
            Some(&json!("s"))
        );
    }

    #[test]
    fn csv_mapping_requires_input_and_complete_columns() {
        let table = parse_csv("a,b\n1,2\n").unwrap();
        assert!(csv_items(&table, &[CsvField::Ignore, CsvField::Ignore]).is_err());
        assert!(csv_items(&table, &[CsvField::Input]).is_err());
    }

    #[test]
    fn batch_import_count_comes_from_the_confirmed_response() {
        let body = json!({"count": 3, "items": [1, 2, 3]});
        assert_eq!(confirmed_import_count(&body), Some(3));
        // A confirmed 200 without a numeric `count` still reports the rows it
        // returned instead of claiming the outcome is unknown.
        assert_eq!(confirmed_import_count(&json!({"items": [1, 2]})), Some(2));
        assert_eq!(confirmed_import_count(&json!({"count": null})), None);
        assert_eq!(confirmed_import_count(&json!({"count": "3"})), None);
    }

    #[test]
    fn new_selection_and_dismiss_rearm_import_after_an_unknown_outcome() {
        let mut state = ImportState::default();
        state.unknown_outcome(&LoadError::Failed("connection reset".to_owned()));
        assert!(
            state.uncertain,
            "an unknown outcome must block a blind re-import"
        );
        assert!(state.error.is_some());

        state.reset();
        assert!(!state.uncertain, "dismissing the banner re-arms the import");
        assert_eq!(state.error, None);
        assert_eq!(state.message, None);

        state.unknown_outcome(&LoadError::Failed("connection reset".to_owned()));
        state.reset();
        assert!(!state.uncertain, "selecting a new file re-arms the import");
    }

    #[test]
    fn a_confirmed_import_reports_the_count_and_clears_the_latch() {
        let mut state = ImportState::default();
        state.unknown_outcome(&LoadError::Failed("connection reset".to_owned()));
        state.confirmed(Some(4));
        assert!(!state.uncertain);
        assert_eq!(state.error, None);
        assert_eq!(state.message.as_deref(), Some("Imported 4 rows"));

        state.confirmed(None);
        assert_eq!(
            state.message.as_deref(),
            Some("Import committed; refresh the dataset to see the new rows")
        );
    }

    #[test]
    fn version_ids_ignore_invalid_values() {
        let query = query_pairs("ids=1,nope,0,2,3");
        let ids = first(&query, "ids")
            .unwrap()
            .split(',')
            .filter_map(|value| value.parse::<i64>().ok())
            .filter(|value| *value > 0)
            .take(2)
            .collect::<Vec<_>>();
        assert_eq!(ids, [1, 2]);
    }
}
