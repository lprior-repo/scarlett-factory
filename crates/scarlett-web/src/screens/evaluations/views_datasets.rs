use dioxus::prelude::*;
use serde_json::{Map, Value, json};

use super::api;
use super::api_transport::LoadError;
use super::components::{EmptyState, LoadErrorView, status_class};
use super::csv::{CsvTable, default_mapping, parse_csv};
use super::dataset_edit::{DatasetEdits, scorer_options};
use super::dataset_import::JsonImport;
use super::dataset_items::{ItemActions, ItemRows, NewItemForm};
use super::models::{Dataset, DatasetItem, DatasetVersion, NewItem, VersionPage};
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
pub(super) struct ImportState {
    error: Option<String>,
    message: Option<String>,
    pub(super) uncertain: bool,
    consumed: bool,
}

impl ImportState {
    fn reset(&mut self) {
        self.error = None;
        self.message = None;
        self.uncertain = false;
        self.consumed = false;
    }

    pub(super) fn consumed(&self) -> bool {
        self.consumed
    }

    pub(super) fn confirmed(&mut self, imported: Option<usize>) {
        self.uncertain = false;
        self.consumed = true;
        self.error = None;
        self.message = Some(match imported {
            Some(imported) => format!("Imported {imported} rows"),
            None => "Import committed; refresh the dataset to see the new rows".to_owned(),
        });
    }

    pub(super) fn unknown_outcome(
        &mut self,
        message: &str,
        confirmed_rows: Option<usize>,
        total_rows: usize,
        chunk: ImportChunk,
    ) {
        self.uncertain = true;
        let confirmed = confirmed_rows.map_or_else(
            || "An earlier chunk was confirmed, but its exact row count is unavailable".to_owned(),
            |confirmed| format!("{confirmed} of {total_rows} rows were confirmed"),
        );
        let attempted = if chunk.end > chunk.start {
            format!(
                " Rows {}–{} may also have been saved.",
                chunk.start + 1,
                chunk.end
            )
        } else {
            String::new()
        };
        self.error = Some(format!(
            "Import stopped after {confirmed}.{attempted} {message}. Refresh the dataset and reconcile the rows manually before importing again."
        ));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ImportChunk {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ImportProgress {
    Complete {
        confirmed_rows: Option<usize>,
    },
    Invalid {
        message: String,
    },
    Failed {
        chunk: ImportChunk,
        confirmed_rows: Option<usize>,
        message: String,
    },
}

const MAX_BATCH_BODY_BYTES: usize = 4_000_000;
const BATCH_ENVELOPE_BYTES: usize = 12;

pub(super) fn import_chunks(items: &[NewItem]) -> Result<Vec<ImportChunk>, String> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut bytes = BATCH_ENVELOPE_BYTES;
    for (index, item) in items.iter().enumerate() {
        let size = serde_json::to_vec(item)
            .map_err(|error| format!("Could not encode import items: {error}"))?
            .len();
        let separator = usize::from(index > start);
        let next = bytes
            .checked_add(size)
            .and_then(|total| total.checked_add(separator))
            .ok_or_else(|| "Import request size overflow".to_owned())?;
        if next > MAX_BATCH_BODY_BYTES {
            if index == start {
                return Err(format!(
                    "Import row {} exceeds the {MAX_BATCH_BODY_BYTES}-byte request limit",
                    index + 1
                ));
            }
            chunks.push(ImportChunk { start, end: index });
            start = index;
            bytes = BATCH_ENVELOPE_BYTES
                .checked_add(size)
                .ok_or_else(|| "Import request size overflow".to_owned())?;
            if bytes > MAX_BATCH_BODY_BYTES {
                return Err(format!(
                    "Import row {} exceeds the {MAX_BATCH_BODY_BYTES}-byte request limit",
                    index + 1
                ));
            }
        } else {
            bytes = next;
        }
    }
    if start < items.len() {
        chunks.push(ImportChunk {
            start,
            end: items.len(),
        });
    }
    Ok(chunks)
}

pub(super) async fn import_items(
    project_id: &str,
    dataset_id: &str,
    items: &[NewItem],
) -> ImportProgress {
    let chunks = match import_chunks(items) {
        Ok(chunks) => chunks,
        Err(message) => return ImportProgress::Invalid { message },
    };
    let mut confirmed_rows: Option<usize> = Some(0);
    for chunk in chunks {
        match batch_add_items(project_id, dataset_id, &items[chunk.start..chunk.end]).await {
            Ok(count) => {
                confirmed_rows = confirmed_rows
                    .and_then(|confirmed| count.and_then(|count| confirmed.checked_add(count)));
            }
            Err(error) => {
                return ImportProgress::Failed {
                    chunk,
                    confirmed_rows,
                    message: error.to_string(),
                };
            }
        }
    }
    ImportProgress::Complete { confirmed_rows }
}

/// Reads the row count out of a confirmed batch-import response.
///
/// The server answers `POST /api/datasets/{id}/items/batch` with
/// `{"count":N,"items":[...]}` (`BatchResponse` in
/// `evaluations/datasets-item-writes.rs`), where `count` covers every
/// row the batch resolved, including idempotent replays. `None` means the 2xx
/// body could not be read, which is still a confirmed commit.
fn confirmed_import_count(body: &Value) -> Option<usize> {
    body.get("count")
        .and_then(Value::as_u64)
        .and_then(|count| usize::try_from(count).ok())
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
        section { class: "screen-error", role: "alert",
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
    rsx! { pre { class: "screen-json", "{serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())}" } }
}

#[component]
pub(crate) fn JsonValue(label: String, value: Value) -> Element {
    rsx! { section { h3 { "{label}" }, pre { "{serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())}" } } }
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
                api::all_datasets_filtered(&project_id, filters).await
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
    let experiments_snapshot = experiments.read();
    let experiments_loaded = experiments_snapshot.as_ref().and_then(|result| result.as_ref().ok());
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
        main { class: "screen-page", "data-testid": "datasets-page",
            header { class: "screen-page-header",
                h1 { "Datasets" }
                button { r#type: "button", onclick: move |_| show_create.set(true), "New dataset" }
            }
            if show_create() {
                div { class: "screen-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "create-dataset-title",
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
            section { aria_label: "Datasets filters", class: "screen-filters",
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
                Some(Ok(_)) if matches!(experiment_filter_value.as_str(), "with" | "without") && experiments_loaded.is_none() => rsx! {
                    if experiments_snapshot.is_none() { Loading { label: "Loading experiments".to_owned() } }
                },
                Some(Ok(_)) => rsx! {
                    table { class: "screen-table",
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
                                    td { {experiment_summary(&ctx.project_id, &dataset.id, experiments_snapshot.as_ref())} }
                                }
                            }
                        }
                    }
                    if filtered.is_empty() { EmptyState { message: "No datasets match your filters".to_owned() } }
                },
                Some(Err(error)) => rsx! { ErrorView { error: error.clone(), title: "Failed to load datasets".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                None => rsx! { Loading { label: "Loading datasets".to_owned() } },
            }
            if let Some(Err(error)) = experiments_snapshot.as_ref() {
                ErrorView { error: error.clone(), title: "Failed to load experiments".to_owned(), retry: { let mut refresh = refresh; move |_| refresh += 1 } }
            }
        }
    }
}

fn api_transport_encode(value: &str) -> String {
    super::api_transport::encode(value)
}

fn version_options(versions: &[DatasetVersion], selected: Option<i64>) -> Vec<i64> {
    let mut numbers = versions
        .iter()
        .map(|version| version.version)
        .collect::<Vec<_>>();
    if let Some(selected) = selected {
        if !numbers.contains(&selected) {
            numbers.push(selected);
        }
    }
    numbers.sort_unstable_by(|left, right| right.cmp(left));
    numbers.dedup();
    numbers
}

fn experiment_summary(
    project_id: &str,
    dataset_id: &str,
    experiments: Option<&Result<Vec<super::models::Experiment>, LoadError>>,
) -> Element {
    let experiments = match experiments {
        None => return rsx! { span { role: "status", "Loading experiments" } },
        Some(Err(_)) => return rsx! { span { "Experiments unavailable" } },
        Some(Ok(items)) => items,
    };
    let (total, complete) = experiments.iter()
        .filter(|experiment| experiment.dataset_id.as_deref() == Some(dataset_id))
        .fold((0usize, 0usize), |(total, complete), experiment| {
            (total + 1, complete + usize::from(experiment.status == "completed"))
        });
    if total == 0 {
        return rsx! {};
    }
    let percent = complete * 100 / total;
    let target = format!(
        "{}/experiments?dataset={}",
        project_path(project_id, ""),
        api_transport_encode(dataset_id)
    );
    rsx! { Link { to: target, "{total} ({percent}%)" } }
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
                let items = api::all_items(&project_id, &id, version).await?;
                let versions = api::all_dataset_versions(&project_id, &id).await;
                Ok::<_, LoadError>((dataset, items, versions))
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
        main { class: "screen-page", "data-testid": "dataset-detail-page",
            match &detail_snapshot {
                Some(Ok((dataset, items, versions))) => rsx! {
                    header { class: "screen-page-header",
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
                        if let Err(error) = versions {
                            ErrorView { error: error.clone(), title: "Failed to load dataset versions".to_owned(), retry: move |_| refresh += 1 }
                        }
                        select { id: "dataset-version", disabled: versions.is_err(), onchange: {
                            let detail_path = detail_path.clone();
                            let ctx = ctx.clone();
                            let navigator = navigator.clone();
                            move |event| {
                            let value = event.value();
                            navigator.push(with_query(&detail_path, &ctx, &[("version", Some(&value))]));
                        } },
                            option { value: "", selected: version.is_none(), "Latest" }
                            for number in version_options(versions.as_deref().unwrap_or(&[]), version) {
                                option {
                                    key: "{number}",
                                    value: "{number}",
                                    selected: version == Some(number),
                                    "v{number}"
                                }
                            }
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
                aside { aria_label: "Dataset item", class: "screen-drawer",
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

#[path = "views_datasets/editing.rs"]
pub(crate) mod editing;
#[path = "views_datasets/versions.rs"]
mod versions;

pub(super) use editing::CsvImport;
pub use editing::dataset_edit;
pub use versions::{dataset_versions, item_versions};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_experiments_are_not_reported_as_still_loading() {
        let mut dom = VirtualDom::new(|| {
            experiment_summary("project", "dataset", Some(&Err(LoadError::Forbidden)))
        });
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Experiments unavailable"));
        assert!(!html.contains("Loading experiments"));
    }

    #[test]
    fn version_options_list_every_version_and_keep_an_unlisted_selection() {
        let versions = vec![
            DatasetVersion { version: 1, ..DatasetVersion::default() },
            DatasetVersion { version: 3, ..DatasetVersion::default() },
            DatasetVersion { version: 3, ..DatasetVersion::default() },
        ];
        assert_eq!(version_options(&versions, Some(2)), vec![3, 2, 1]);
        assert_eq!(version_options(&versions, None), vec![3, 1]);
    }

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
        assert_eq!(confirmed_import_count(&json!({"items": [1, 2]})), None);
        assert_eq!(confirmed_import_count(&json!({"count": null})), None);
        assert_eq!(confirmed_import_count(&json!({"count": "3"})), None);
    }

    #[test]
    fn new_selection_and_dismiss_rearm_import_after_an_unknown_outcome() {
        let mut state = ImportState::default();
        state.unknown_outcome(
            "connection reset",
            Some(0),
            1,
            ImportChunk { start: 0, end: 1 },
        );
        assert!(
            state.uncertain,
            "an unknown outcome must block a blind re-import"
        );
        assert!(state.error.is_some());

        state.reset();
        assert!(!state.uncertain, "dismissing the banner re-arms the import");
        assert_eq!(state.error, None);
        assert_eq!(state.message, None);

        state.unknown_outcome(
            "connection reset",
            Some(0),
            1,
            ImportChunk { start: 0, end: 1 },
        );
        state.reset();
        assert!(!state.uncertain, "selecting a new file re-arms the import");
    }

    #[test]
    fn a_confirmed_import_reports_the_count_and_clears_the_latch() {
        let mut state = ImportState::default();
        state.unknown_outcome(
            "connection reset",
            Some(0),
            1,
            ImportChunk { start: 0, end: 1 },
        );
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
    fn a_confirmed_import_consumes_the_batch_until_the_user_starts_over() {
        let mut state = ImportState::default();
        assert!(!state.consumed());
        state.confirmed(Some(2));
        assert!(
            state.consumed(),
            "a confirmed batch must not be importable a second time"
        );
        state.reset();
        assert!(!state.consumed(), "a new file selection re-arms the import");
    }

    #[test]
    fn import_chunks_cover_empty_small_split_and_oversized_inputs() {
        let item = |size| NewItem {
            input: json!("x".repeat(size)),
            ground_truth: None,
            metadata: None,
        };
        assert_eq!(import_chunks(&[]).unwrap(), []);
        assert_eq!(
            import_chunks(&[item(1), item(2)]).unwrap(),
            [ImportChunk { start: 0, end: 2 }]
        );
        assert_eq!(
            import_chunks(&[item(2_000_000), item(2_000_000)]).unwrap(),
            [
                ImportChunk { start: 0, end: 1 },
                ImportChunk { start: 1, end: 2 }
            ]
        );
        let error = import_chunks(&[item(MAX_BATCH_BODY_BYTES)]).unwrap_err();
        assert!(error.contains("Import row 1 exceeds"), "{error}");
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
