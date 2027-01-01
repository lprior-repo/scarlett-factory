use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::ScreenContext;
use super::api;
use super::api_transport::{LoadError, encode};
use super::components::{EmptyState, LoadErrorView, status_class};
use super::models::{
    Comparison, Dataset, Experiment, ExperimentPage, ExperimentResult, NewExperiment, ResultPage,
    ReviewSummary, Score,
};
use super::url::build_query;

const TARGET_TYPES: [(&str, &str); 4] = [
    ("agent", "Agent"),
    ("agent-controller", "Agent controller"),
    ("workflow", "Workflow"),
    ("scorer", "Scorer"),
];

#[derive(Clone, Debug)]
struct ListData {
    experiments: ExperimentPage,
    datasets: Vec<Dataset>,
    review: ReviewSummary,
}

#[derive(Clone, Debug)]
struct CompareData {
    experiments: Vec<Experiment>,
    comparison: Comparison,
}

#[derive(Clone, Debug)]
struct DetailData {
    experiment: Experiment,
    results: ResultPage,
    scores: Vec<Score>,
}

fn experiments_path(project_id: &str, suffix: &str, query: String) -> String {
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    format!(
        "/factories/{}/experiments{suffix}{query}",
        encode(project_id)
    )
}

fn experiment_path(project_id: &str, experiment_id: &str) -> String {
    experiments_path(
        project_id,
        &format!("/{}", encode(experiment_id)),
        String::new(),
    )
}

fn changed_query(context: &ScreenContext, changes: &[(&str, Option<String>)]) -> String {
    let mut query = context.query.clone();
    for (key, value) in changes {
        match value {
            Some(value) if !value.is_empty() => {
                query.insert((*key).to_owned(), vec![value.clone()]);
            }
            _ => {
                query.remove(*key);
            }
        }
    }
    build_query(&query)
}

fn comparison_path(
    context: &ScreenContext,
    dataset: &str,
    baseline: &str,
    contenders: &[String],
) -> String {
    let mut query = context.query.clone();
    query.insert("dataset".to_owned(), vec![dataset.to_owned()]);
    query.insert("baseline".to_owned(), vec![baseline.to_owned()]);
    query.insert("contender".to_owned(), contenders.to_vec());
    query.remove("page");
    experiments_path(&context.project_id, "/compare", build_query(&query))
}

fn payload(value: &Value) -> String {
    match value {
        Value::Null => "—".to_owned(),
        Value::String(value) => value.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

fn status_label(status: &str) -> &str {
    match status {
        "completed" => "Run completed",
        "running" => "Run in progress",
        "failed" => "Run failed",
        "pending" => "Run queued",
        other => other,
    }
}

fn target_label(target_type: Option<&str>) -> &str {
    match target_type {
        Some("agent") => "Agent",
        Some("agent-controller") => "Agent controller",
        Some("workflow") => "Workflow",
        Some("scorer") => "Scorer",
        Some("processor") => "Processor",
        Some(_) => "External (caller-run)",
        None => "External (caller-run)",
    }
}

fn review_label(review: &ReviewSummary, experiment_id: &str) -> String {
    let Some(count) = review
        .counts
        .iter()
        .find(|count| count.experiment_id == experiment_id)
    else {
        return "—".to_owned();
    };
    if count.total == 0 {
        "—".to_owned()
    } else if count.needs_review > 0 {
        format!("{} pending", count.needs_review)
    } else {
        format!("{}/{} reviewed", count.complete, count.total)
    }
}

fn list_filters(context: &ScreenContext) -> Vec<(&'static str, String)> {
    let mut filters = Vec::new();
    for key in [
        "experimentSetId",
        "comparisonId",
        "variantId",
        "trialIndex",
        "targetType",
        "targetId",
    ] {
        if let Some(value) = context.first(key).filter(|value| !value.is_empty()) {
            filters.push((key, value.to_owned()));
        }
    }
    let field = match context.first("sort") {
        Some("status") => "status",
        _ => "createdAt",
    };
    let direction = match context.first("dir").or_else(|| context.first("direction")) {
        Some("ASC") | Some("asc") => "ASC",
        _ => "DESC",
    };
    filters.push(("orderBy[field]", field.to_owned()));
    filters.push(("orderBy[direction]", direction.to_owned()));
    filters
}

fn page_number(context: &ScreenContext) -> i64 {
    context
        .first("page")
        .and_then(|page| page.parse().ok())
        .filter(|page| *page >= 0)
        .unwrap_or(0)
}

fn result_status(context: &ScreenContext) -> Option<&str> {
    context
        .first("status")
        .filter(|status| matches!(*status, "needs-review" | "reviewed" | "complete"))
}

fn parse_request_context(source: &str) -> Result<Option<Value>, String> {
    if source.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("Request context must be a JSON object".to_owned());
    }
    Ok(Some(value))
}

#[component]
fn NewExperimentForm(
    context: ScreenContext,
    datasets: Vec<Dataset>,
    on_cancel: EventHandler<()>,
    on_created: EventHandler<String>,
) -> Element {
    let initial_dataset = context
        .first("dataset")
        .or(context.dataset_id.as_deref())
        .unwrap_or_default()
        .to_owned();
    let mut dataset = use_signal(|| initial_dataset);
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut target_type = use_signal(|| "agent".to_owned());
    let mut target_id = use_signal(String::new);
    let mut version = use_signal(String::new);
    let mut request_context = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let can_submit = !dataset.read().is_empty()
        && !name.read().trim().is_empty()
        && !target_id.read().trim().is_empty()
        && !*pending.read();
    rsx! {
        form {
            class: "experiment-create-form",
            aria_label: "New experiment",
            onsubmit: move |event| {
                event.prevent_default();
                if !can_submit {
                    return;
                }
                let version = match version.read().trim() {
                    "" => None,
                    value => match value.parse::<i64>() {
                        Ok(value) if value > 0 => Some(value),
                        _ => {
                            error.set(Some("Dataset version must be a positive number".to_owned()));
                            return;
                        }
                    },
                };
                let request_context = match parse_request_context(&request_context.read()) {
                    Ok(value) => value,
                    Err(message) => {
                        error.set(Some(message));
                        return;
                    }
                };
                let description = description.read().trim().to_owned();
                let body = NewExperiment {
                    name: name.read().trim().to_owned(),
                    description: (!description.is_empty()).then_some(description),
                    target_type: target_type.read().clone(),
                    target_id: target_id.read().trim().to_owned(),
                    version,
                    request_context,
                };
                let dataset = dataset.read().clone();
                let project_id = context.project_id.clone();
                pending.set(true);
                error.set(None);
                spawn(async move {
                    let result = api::create_experiment(&project_id, &dataset, &body).await;
                    pending.set(false);
                    match result {
                        Ok(summary) => on_created.call(summary.experiment_id),
                        Err(failure) => error.set(Some(format!("Failed to start experiment: {failure}"))),
                    }
                });
            },
            h2 { "New experiment" }
            p { "Run every item in a dataset through an agent, workflow or scorer." }
            label { r#for: "experiment-dataset", "Dataset" }
            select {
                id: "experiment-dataset",
                required: true,
                value: dataset.read().clone(),
                onchange: move |event| dataset.set(event.value()),
                option { value: "", "Select a dataset" }
                for item in &datasets {
                    option { key: "{item.id}", value: "{item.id}", "{item.name}" }
                }
            }
            label { r#for: "experiment-name", "Experiment name" }
            input {
                id: "experiment-name",
                required: true,
                value: name.read().clone(),
                oninput: move |event| name.set(event.value()),
            }
            label { r#for: "experiment-description", "Description" }
            textarea {
                id: "experiment-description",
                placeholder: "Optional",
                value: description.read().clone(),
                oninput: move |event| description.set(event.value()),
            }
            label { r#for: "experiment-target-type", "Target type" }
            select {
                id: "experiment-target-type",
                value: target_type.read().clone(),
                onchange: move |event| target_type.set(event.value()),
                for (value, label) in TARGET_TYPES {
                    option { key: "{value}", value: "{value}", "{label}" }
                }
            }
            label { r#for: "experiment-target-id", "Target ID" }
            input {
                id: "experiment-target-id",
                required: true,
                placeholder: "Pick an agent, workflow or scorer",
                value: target_id.read().clone(),
                oninput: move |event| target_id.set(event.value()),
            }
            label { r#for: "experiment-version", "Dataset version" }
            input {
                id: "experiment-version",
                r#type: "number",
                min: "1",
                value: version.read().clone(),
                oninput: move |event| version.set(event.value()),
            }
            label { r#for: "experiment-request-context", "Request context (JSON)" }
            textarea {
                id: "experiment-request-context",
                aria_label: "Request context JSON",
                value: request_context.read().clone(),
                oninput: move |event| request_context.set(event.value()),
            }
            if let Some(message) = error.read().as_ref() {
                div { class: "parity-error", role: "alert",
                    p { "{message}" }
                    button { r#type: "button", onclick: move |_| error.set(None), "Dismiss" }
                }
            }
            div { class: "form-actions",
                button { r#type: "button", disabled: *pending.read(), onclick: move |_| on_cancel.call(()), "Cancel" }
                button { r#type: "submit", disabled: !can_submit,
                    if *pending.read() { "Starting…" } else { "Run experiment" }
                }
            }
        }
    }
}

pub fn experiments_list(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut creating = use_signal(|| false);
    let mut search = use_signal(|| context.first("q").unwrap_or_default().to_owned());
    let mut selected = use_signal(Vec::<String>::new);
    let mut delete_candidate = use_signal(|| None::<String>);
    let mut mutation_error = use_signal(|| None::<String>);
    let resource_context = context.clone();
    let resource_project_id = context.project_id.clone();
    let experiments = use_resource({
        let resource_context = resource_context.clone();
        let resource_project_id = resource_project_id.clone();
        move || {
            let _ = refresh();
            let resource_context = resource_context.clone();
            let resource_project_id = resource_project_id.clone();
            async move {
                let page = page_number(&resource_context);
                let dataset = resource_context
                    .first("dataset")
                    .or(resource_context.dataset_id.as_deref());
                let filters = list_filters(&resource_context);
                let (page, datasets, review) = futures::join!(
                    api::list_experiments(&resource_project_id, page, dataset, &filters),
                    api::all_datasets(&resource_project_id),
                    api::review_summary(&resource_project_id)
                );
                Ok::<_, LoadError>(ListData {
                    experiments: page?,
                    datasets: datasets?,
                    review: review?,
                })
            }
        }
    });
    let dataset_filter = context
        .first("dataset")
        .or(context.dataset_id.as_deref())
        .unwrap_or_default()
        .to_owned();
    let target_type_filter = context.first("targetType").unwrap_or_default().to_owned();
    let target_id_filter = context.first("targetId").unwrap_or_default().to_owned();
    let sort_filter = context.first("sort").unwrap_or("createdAt").to_owned();
    let direction_filter = context.first("dir").unwrap_or("DESC").to_owned();
    let experiments_snapshot = experiments.read().clone();
    let created_navigator = navigator.clone();
    rsx! {
        main { class: "experiments-page",
            header { class: "page-header",
                h1 { "Experiments" }
                button {
                    r#type: "button",
                    onclick: move |_| creating.set(!creating()),
                    "New experiment"
                }
            }
            if *creating.read() {
                NewExperimentForm {
                    context: context.clone(),
                    datasets: experiments_snapshot.as_ref().and_then(|result| result.as_ref().ok()).map(|data| data.datasets.clone()).unwrap_or_default(),
                    on_cancel: move |_| creating.set(false),
                    on_created: {
                        let context = context.clone();
                        let created_navigator = created_navigator.clone();
                        move |id: String| {
                            creating.set(false);
                            created_navigator.push(experiment_path(&context.project_id, &id));
                        }
                    },
                }
            }
            section { class: "experiment-filters", aria_label: "Experiments filters",
                label { r#for: "experiment-search", "Search" }
                input {
                    id: "experiment-search",
                    r#type: "search",
                    placeholder: "Filter experiments",
                    value: search.read().clone(),
                    oninput: move |event| search.set(event.value()),
                }
                label { r#for: "experiment-dataset-filter", "Dataset" }
                select {
                    id: "experiment-dataset-filter",
                    value: dataset_filter.clone(),
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("dataset", Some(event.value())), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "", "All datasets" }
                    if let Some(Ok(data)) = experiments_snapshot.as_ref() {
                        for dataset in &data.datasets {
                            option { key: "{dataset.id}", value: "{dataset.id}", "{dataset.name}" }
                        }
                    }
                }
                label { r#for: "experiment-target-type-filter", "Target type" }
                select {
                    id: "experiment-target-type-filter",
                    value: target_type_filter.clone(),
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("targetType", Some(event.value())), ("targetId", None), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "", "All target types" }
                    for (value, label) in TARGET_TYPES {
                        option { key: "{value}", value: "{value}", "{label}" }
                    }
                    option { value: "processor", "Processor" }
                }
                label { r#for: "experiment-target-id-filter", "Target" }
                input {
                    id: "experiment-target-id-filter",
                    value: target_id_filter.clone(),
                    oninput: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("targetId", Some(event.value())), ("page", None)]);
                        navigator.replace(experiments_path(&context.project_id, "", query));
                    } },
                }
                label { r#for: "experiment-sort", "Sort" }
                select {
                    id: "experiment-sort",
                    value: sort_filter.clone(),
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("sort", Some(event.value())), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "createdAt", "Date" }
                    option { value: "status", "Status" }
                }
                label { r#for: "experiment-direction", "Direction" }
                select {
                    id: "experiment-direction",
                    value: direction_filter.clone(),
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("dir", Some(event.value())), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "DESC", "Descending" }
                    option { value: "ASC", "Ascending" }
                }
            }
            if let Some(message) = mutation_error.read().as_ref() {
                div { class: "parity-error", role: "alert",
                    p { "{message}" }
                    button { r#type: "button", onclick: move |_| mutation_error.set(None), "Dismiss" }
                }
            }
            match &experiments_snapshot {
                Some(Ok(data)) => {
                    let data = data.clone();
                    let query = search.read().trim().to_lowercase();
                    let rows: Vec<Experiment> = data.experiments.experiments.iter().filter(|experiment| {
                        query.is_empty() || experiment.display_name().to_lowercase().contains(&query)
                            || experiment.description.as_deref().unwrap_or_default().to_lowercase().contains(&query)
                            || experiment.id.to_lowercase().contains(&query)
                    }).cloned().collect();
                    let chosen: Vec<Experiment> = selected.read().iter().filter_map(|id| {
                        data.experiments.experiments.iter().find(|experiment| &experiment.id == id).cloned()
                    }).collect();
                    let comparison_dataset = chosen.first().and_then(|experiment| experiment.dataset_id.clone());
                    let comparable = chosen.len() >= 2 && chosen.len() <= 10 && comparison_dataset.is_some()
                        && chosen.iter().all(|experiment| experiment.dataset_id == comparison_dataset);
                    rsx! {
                        div { class: "experiment-selection",
                            span { "{chosen.len()} selected" }
                            button {
                                r#type: "button",
                                disabled: chosen.is_empty(),
                                onclick: move |_| selected.set(Vec::new()),
                                "Clear selection"
                            }
                            button {
                                r#type: "button",
                                disabled: !comparable,
                                title: if comparable { "Compare experiments" } else if chosen.len() < 2 { "Select at least two experiments to compare" } else { "Only experiments from the same dataset can be compared" },
                                onclick: {
                                    let context = context.clone();
                                    let navigator = navigator.clone();
                                    let chosen = chosen.clone();
                                    let comparison_dataset = comparison_dataset.clone();
                                    move |_| {
                                    if comparable {
                                        if let (Some(dataset), Some(baseline)) = (comparison_dataset.clone(), chosen.first().map(|experiment| experiment.id.clone())) {
                                            let contenders = chosen.iter().skip(1).map(|experiment| experiment.id.clone()).collect::<Vec<_>>();
                                            navigator.push(comparison_path(&context, &dataset, &baseline, &contenders));
                                        }
                                    }
                                    }
                                },
                                "Compare"
                            }
                        }
                        if rows.is_empty() {
                            if data.experiments.experiments.is_empty() && dataset_filter.is_empty() && target_type_filter.is_empty() && target_id_filter.is_empty() {
                                EmptyState { message: "No Experiments yet. Run an experiment from a dataset to evaluate your agents and workflows.".to_owned() }
                            } else {
                                EmptyState { message: "No experiments match your filters".to_owned() }
                            }
                        } else {
                            div { class: "table-scroll",
                                table { class: "experiments-table",
                                    thead { tr {
                                        th { "Select" }
                                        th { "Experiment" }
                                        th { "Description" }
                                        th { "Dataset" }
                                        th { "Target" }
                                        th { "Status" }
                                        th { "Items" }
                                        th { "Processed" }
                                        th { "Errored" }
                                        th { "Review" }
                                        th { "Date" }
                                        th { "Actions" }
                                    }}
                                    tbody {
                                        for experiment in rows {
                                            tr { key: "{experiment.id}",
                                                td {
                                                    input {
                                                        r#type: "checkbox",
                                                        aria_label: "Select experiment {experiment.id}",
                                                        checked: selected.read().contains(&experiment.id),
                                                        onchange: {
                                                            let id = experiment.id.clone();
                                                            move |_| {
                                                                let mut current = selected.read().clone();
                                                                if let Some(index) = current.iter().position(|existing| existing == &id) {
                                                                    current.remove(index);
                                                                } else if current.len() < 10 {
                                                                    current.push(id.clone());
                                                                }
                                                                selected.set(current);
                                                            }
                                                        },
                                                    }
                                                }
                                                td { Link { to: experiment_path(&context.project_id, &experiment.id), "{experiment.display_name()}" } }
                                                td { "{experiment.description.as_deref().unwrap_or_default()}" }
                                                td {
                                                    "{experiment.dataset_id.as_deref().and_then(|id| data.datasets.iter().find(|dataset| dataset.id == id).map(|dataset| dataset.name.as_str())).unwrap_or_default()}"
                                                }
                                                td { "{target_label(experiment.target_type.as_deref())} {experiment.target_id.as_deref().unwrap_or_default()}" }
                                                td { span { class: status_class(&experiment.status), "{status_label(&experiment.status)}" } }
                                                td { "{experiment.total_items}" }
                                                td { "{experiment.succeeded_count}" }
                                                td { "{experiment.failed_count}" }
                                                td { "{review_label(&data.review, &experiment.id)}" }
                                                td { "{experiment.created_at}" }
                                                td {
                                                    button {
                                                        r#type: "button",
                                                        aria_label: "Delete experiment {experiment.id}",
                                                        onclick: {
                                                            let id = experiment.id.clone();
                                                            move |_| delete_candidate.set(Some(id.clone())),
                                                        },
                                                        "Delete"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        nav { class: "pagination", aria_label: "Experiments pages",
                            if page_number(&context) > 0 {
                                button { r#type: "button", onclick: {
                                    let context = context.clone();
                                    let navigator = navigator.clone();
                                    move |_| {
                                    let query = changed_query(&context, &[("page", Some((page_number(&context) - 1).to_string()))]);
                                    navigator.push(experiments_path(&context.project_id, "", query));
                                } }, "Previous" }
                            }
                            span { "Page ", "{data.experiments.pagination.page}", " of ", "{data.experiments.pagination.total}", " results" }
                            if data.experiments.pagination.has_more {
                                button { r#type: "button", onclick: {
                                    let context = context.clone();
                                    let navigator = navigator.clone();
                                    move |_| {
                                    let query = changed_query(&context, &[("page", Some((page_number(&context) + 1).to_string()))]);
                                    navigator.push(experiments_path(&context.project_id, "", query));
                                } }, "Next" }
                            }
                        }
                    }
                }
                Some(Err(error)) => rsx! {
                    LoadErrorView { message: format!("Failed to load experiments: {error}"), retry: { let mut refresh = refresh; move |_| refresh += 1 } }
                },
                None => rsx! { p { class: "parity-loading", role: "status", aria_label: "Loading experiments", "Loading experiments…" } },
            }
            if let Some(id) = delete_candidate.read().clone() {
                section { class: "confirm-dialog", role: "alertdialog", aria_label: "Delete Experiment",
                    h2 { "Delete Experiment" }
                    p { "Its results and traces will be deleted too. This can't be undone." }
                    button { r#type: "button", onclick: move |_| delete_candidate.set(None), "Cancel" }
                    button {
                        r#type: "button",
                        onclick: {
                            let project_id = context.project_id.clone();
                            move |_| {
                            let id = id.clone();
                            let project_id = project_id.clone();
                            delete_candidate.set(None);
                            spawn(async move {
                                match api::delete_experiment(&project_id, &id).await {
                                    Ok(()) => {
                                        selected.write().retain(|selected| selected != &id);
                                        refresh += 1;
                                    }
                                    Err(error) => mutation_error.set(Some(format!("Failed to delete experiment: {error}"))),
                                }
                            });
                            }
                        },
                        "Delete experiment"
                    }
                }
            }
        }
    }
}

pub fn compare_experiments(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let dataset = context
        .first("dataset")
        .or(context.dataset_id.as_deref())
        .unwrap_or_default()
        .to_owned();
    let baseline = context.first("baseline").unwrap_or_default().to_owned();
    let mut contenders = Vec::<String>::new();
    for id in context.all("contender") {
        if !id.is_empty() && id != &baseline && !contenders.contains(id) && contenders.len() < 9 {
            contenders.push(id.clone());
        }
    }
    let complete = !dataset.is_empty() && !baseline.is_empty() && !contenders.is_empty();
    let resource_context = context.clone();
    let resource_project_id = context.project_id.clone();
    let resource_dataset = dataset.clone();
    let resource_baseline = baseline.clone();
    let resource_contenders = contenders.clone();
    let comparison = use_resource({
        let resource_dataset = resource_dataset.clone();
        let resource_baseline = resource_baseline.clone();
        let resource_contenders = resource_contenders.clone();
        let resource_project_id = resource_project_id.clone();
        move || {
            let _ = refresh();
            let resource_dataset = resource_dataset.clone();
            let resource_baseline = resource_baseline.clone();
            let resource_contenders = resource_contenders.clone();
            let resource_project_id = resource_project_id.clone();
            async move {
                if resource_dataset.is_empty()
                    || resource_baseline.is_empty()
                    || resource_contenders.is_empty()
                {
                    return Ok::<_, LoadError>(None);
                }
                let mut ids = vec![resource_baseline.clone()];
                ids.extend(resource_contenders.iter().cloned());
                let loaded = futures::future::join_all(ids.iter().map(|id| {
                    api::get_dataset_experiment(&resource_project_id, &resource_dataset, id)
                }))
                .await;
                let mut experiments = Vec::with_capacity(ids.len());
                for experiment in loaded {
                    experiments.push(experiment?);
                }
                let result = api::compare(
                    &resource_project_id,
                    &resource_dataset,
                    &ids,
                    &resource_baseline,
                )
                .await?;
                Ok(Some(CompareData {
                    experiments,
                    comparison: result,
                }))
            }
        }
    });
    let comparison_snapshot = comparison.read().clone();
    rsx! {
        main { class: "compare-experiments-page",
            header { class: "page-header",
                h1 { "Experiments comparison" }
                Link { to: experiments_path(&context.project_id, "", String::new()), "Back to experiments" }
            }
            if !complete {
                EmptyState { message: "Select two to ten experiments to compare.".to_owned() }
                p { "Use the URL format: /experiments/compare?dataset=<datasetId>&baseline=<experimentId>&contender=<experimentId>" }
            } else {
                match &comparison_snapshot {
                    Some(Ok(Some(data))) => rsx! {
                        p { "Comparing ", "{data.experiments.len()}", " experiments" }
                        div { class: "table-scroll",
                            table { class: "comparison-table",
                                thead {
                                    tr {
                                        th { "Items" }
                                        for (index, experiment) in data.experiments.iter().enumerate() {
                                            th { key: "{experiment.id}",
                                                div { "{experiment.display_name()}" }
                                                div { if index == 0 { "Baseline" } else { "Contender {index}" } }
                                                if index > 0 {
                                                    button {
                                                        r#type: "button",
                                                        onclick: {
                                                            let context = context.clone();
                                                            let dataset = dataset.clone();
                                                            let navigator = navigator.clone();
                                                            let experiment_id = experiment.id.clone();
                                                            let experiments = data.experiments.clone();
                                                            move |_| {
                                                            let context = context.clone();
                                                            let dataset = dataset.clone();
                                                            let next_baseline = experiment_id.clone();
                                                            let mut next_contenders = vec![experiments[0].id.clone()];
                                                            next_contenders.extend(experiments.iter().skip(1).filter(|item| item.id != next_baseline).map(|item| item.id.clone()));
                                                            navigator.push(comparison_path(&context, &dataset, &next_baseline, &next_contenders));
                                                        } },
                                                        "Set as baseline"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    tr { aria_label: "Summary",
                                        th { "Status" }
                                        for experiment in &data.experiments {
                                            td { key: "{experiment.id}", "{status_label(&experiment.status)}" }
                                        }
                                    }
                                }
                                tbody {
                                    for item in &data.comparison.items {
                                        tr { key: "{item.item_id}", aria_label: "{item.item_id}",
                                            th {
                                                div { "Item ID: {item.item_id}" }
                                                details {
                                                    summary { "Input" }
                                                    pre { "{payload(&item.input)}" }
                                                }
                                                details {
                                                    summary { "Ground truth" }
                                                    pre { "{payload(&item.ground_truth)}" }
                                                }
                                            }
                                            for experiment in &data.experiments {
                                                td { key: "{experiment.id}",
                                                    match item.results.get(&experiment.id) {
                                                        Some(Some(result)) => rsx! {
                                                            details { open: true,
                                                                summary { "Output" }
                                                                pre { "{payload(&result.output)}" }
                                                            }
                                                            if !result.scores.is_empty() {
                                                                ul { aria_label: "Scores",
                                                                    for (scorer, score) in &result.scores {
                                                                        li { key: "{scorer}", "{scorer}: {score.map(|score| score.to_string()).unwrap_or_default()}" }
                                                                    }
                                                                }
                                                            }
                                                        },
                                                        _ => rsx! { span { "—" } },
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    Some(Ok(None)) => rsx! { EmptyState { message: "Select two to ten experiments to compare.".to_owned() } },
                    Some(Err(error)) => rsx! {
                        LoadErrorView { message: format!("Failed to load experiments: {error}"), retry: { let mut refresh = refresh; move |_| refresh += 1 } }
                    },
                    None => rsx! { p { class: "parity-loading", role: "status", "Loading comparison…" } },
                }
            }
        }
    }
}

#[component]
fn ExperimentSettings(
    project_id: String,
    experiment: Experiment,
    dataset: String,
    on_changed: EventHandler<()>,
    on_deleted: EventHandler<()>,
) -> Element {
    let mut name = use_signal(|| experiment.display_name().to_owned());
    let mut description = use_signal(|| experiment.description.clone().unwrap_or_default());
    let mut confirming_delete = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let experiment_id = experiment.id.clone();
    let submit_experiment_id = experiment_id.clone();
    let delete_project_id = project_id.clone();
    rsx! {
        section { class: "experiment-settings", aria_label: "Experiment actions",
            h2 { "Experiment settings" }
            form {
                onsubmit: move |event| {
                    event.prevent_default();
                    if name.read().trim().is_empty() || *pending.read() {
                        return;
                    }
                    let name = name.read().trim().to_owned();
                    let description = description.read().trim().to_owned();
                    let description = (!description.is_empty()).then_some(description);
                    let dataset = dataset.clone();
                    let experiment_id = submit_experiment_id.clone();
                    pending.set(true);
                    error.set(None);
                    spawn(async move {
                        let result = api::update_experiment(&project_id, &dataset, &experiment_id, &name, description.as_deref()).await;
                        pending.set(false);
                        match result {
                            Ok(_) => on_changed.call(()),
                            Err(failure) => error.set(Some(format!("Failed to rename experiment: {failure}"))),
                        }
                    });
                },
                label { r#for: "rename-experiment-name", "Name" }
                input {
                    id: "rename-experiment-name",
                    required: true,
                    value: name.read().clone(),
                    oninput: move |event| name.set(event.value()),
                }
                label { r#for: "rename-experiment-description", "Description" }
                textarea {
                    id: "rename-experiment-description",
                    placeholder: "Enter experiment description (optional)",
                    value: description.read().clone(),
                    oninput: move |event| description.set(event.value()),
                }
                button { r#type: "submit", disabled: *pending.read() || name.read().trim().is_empty(), "Save changes" }
            }
            if !*confirming_delete.read() {
                button { r#type: "button", onclick: move |_| confirming_delete.set(true), "Delete experiment" }
            } else {
                div { role: "alertdialog", aria_label: "Delete Experiment",
                    p { "Its results and traces will be deleted too. This can't be undone." }
                    button { r#type: "button", disabled: *pending.read(), onclick: move |_| confirming_delete.set(false), "Cancel" }
                    button {
                        r#type: "button",
                        disabled: *pending.read(),
                        onclick: move |_| {
                            let experiment_id = experiment_id.clone();
                            let project_id = delete_project_id.clone();
                            pending.set(true);
                            error.set(None);
                            spawn(async move {
                                let result = api::delete_experiment(&project_id, &experiment_id).await;
                                pending.set(false);
                                match result {
                                    Ok(()) => on_deleted.call(()),
                                    Err(failure) => error.set(Some(format!("Failed to delete experiment: {failure}"))),
                                }
                            });
                        },
                        "Delete experiment"
                    }
                }
            }
            if let Some(message) = error.read().as_ref() {
                p { class: "parity-error", role: "alert", "{message}" }
            }
        }
    }
}

#[component]
fn ResultEditor(
    project_id: String,
    dataset: String,
    experiment: String,
    result: ExperimentResult,
    on_changed: EventHandler<()>,
) -> Element {
    let mut status = use_signal(|| result.status.clone().unwrap_or_default());
    let mut tags = use_signal(|| result.tags.clone().unwrap_or_default().join(", "));
    let mut comment = use_signal(|| result.comment.clone().unwrap_or_default());
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let result_id = result.id.clone();
    let editor_project_id = project_id.clone();
    let result_label = result.id.clone();
    rsx! {
        form {
            class: "result-review-editor",
            aria_label: "Review result {result_label}",
            onsubmit: move |event| {
                event.prevent_default();
                if *pending.read() {
                    return;
                }
                let status = status.read().clone();
                let tags = tags.read().split(',').map(str::trim).filter(|tag| !tag.is_empty()).map(str::to_owned).collect::<Vec<_>>();
                let comment = comment.read().trim().to_owned();
                let body = json!({
                    "status": if status.is_empty() { Value::Null } else { Value::String(status) },
                    "tags": tags,
                    "comment": if comment.is_empty() { Value::Null } else { Value::String(comment) },
                });
                let dataset = dataset.clone();
                let experiment = experiment.clone();
                let result_id = result_id.clone();
                let project_id = editor_project_id.clone();
                pending.set(true);
                error.set(None);
                spawn(async move {
                    let result = api::update_result(&project_id, &dataset, &experiment, &result_id, &body).await;
                    pending.set(false);
                    match result {
                        Ok(_) => on_changed.call(()),
                        Err(failure) => error.set(Some(format!("Failed to update result: {failure}"))),
                    }
                });
            },
            label { r#for: "result-status-{result_label}", "Review status" }
            select {
                id: "result-status-{result_label}",
                value: status.read().clone(),
                onchange: move |event| status.set(event.value()),
                option { value: "", "No review status" }
                option { value: "needs-review", "Needs review" }
                option { value: "reviewed", "Reviewed" }
                option { value: "complete", "Complete" }
            }
            label { r#for: "result-tags-{result_label}", "Tags" }
            input {
                id: "result-tags-{result_label}",
                placeholder: "tag, another-tag",
                value: tags.read().clone(),
                oninput: move |event| tags.set(event.value()),
            }
            label { r#for: "result-comment-{result_label}", "Comment" }
            textarea {
                id: "result-comment-{result_label}",
                value: comment.read().clone(),
                oninput: move |event| comment.set(event.value()),
            }
            button { r#type: "submit", disabled: *pending.read(), if *pending.read() { "Saving…" } else { "Save review" } }
            if let Some(message) = error.read().as_ref() {
                p { class: "parity-error", role: "alert", "{message}" }
            }
        }
    }
}

pub fn experiment_detail(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let experiment_id = context.experiment_id.clone().unwrap_or_default();
    let resource_context = context.clone();
    let resource_project_id = context.project_id.clone();
    let detail = use_resource({
        let resource_context = resource_context.clone();
        let resource_project_id = resource_project_id.clone();
        move || {
            let _ = refresh();
            let resource_context = resource_context.clone();
            let resource_project_id = resource_project_id.clone();
            async move {
                let id = resource_context.experiment_id.clone().unwrap_or_default();
                if id.is_empty() {
                    return Err(LoadError::NotFound);
                }
                let summary = api::get_experiment(&resource_project_id, &id).await?;
                let dataset = summary
                    .dataset_id
                    .clone()
                    .or_else(|| resource_context.dataset_id.clone())
                    .ok_or(LoadError::NotFound)?;
                let experiment =
                    api::get_dataset_experiment(&resource_project_id, &dataset, &id).await?;
                let status = result_status(&resource_context);
                let page = page_number(&resource_context);
                let (results, scores) = futures::join!(
                    api::experiment_results(&resource_project_id, &dataset, &id, page, status),
                    api::run_scores(&resource_project_id, &id)
                );
                Ok::<_, LoadError>(DetailData {
                    experiment,
                    results: results?,
                    scores: scores.unwrap_or_default(),
                })
            }
        }
    });
    let status_filter = result_status(&context).unwrap_or_default().to_owned();
    rsx! {
        main { class: "experiment-detail-page",
            header { class: "page-header",
                Link { to: experiments_path(&context.project_id, "", String::new()), "Back to experiments" }
                match &*detail.read() {
                    Some(Ok(data)) => rsx! {
                        h1 { "{data.experiment.display_name()}" }
                        p { span { class: status_class(&data.experiment.status), "{status_label(&data.experiment.status)}" } }
                    },
                    _ => rsx! { h1 { "Experiment" } },
                }
            }
            match &*detail.read() {
                Some(Ok(data)) => {
                    let dataset = data.experiment.dataset_id.clone().or_else(|| context.dataset_id.clone()).unwrap_or_default();
                    let selected = context.item_id.as_ref().and_then(|item_id| {
                        data.results.results.iter().find(|result| &result.item_id == item_id).cloned()
                    });
                    rsx! {
                        dl { class: "experiment-summary",
                            div { dt { "Experiment ID" } dd { "{data.experiment.id}" } }
                            div { dt { "Target" } dd { "{target_label(data.experiment.target_type.as_deref())}" } dd { "{data.experiment.target_id.as_deref().unwrap_or_default()}" } }
                            div { dt { "Items" } dd { "{data.experiment.total_items}" } }
                            div { dt { "Processed" } dd { "{data.experiment.succeeded_count}" } }
                            div { dt { "Errored" } dd { "{data.experiment.failed_count}" } }
                            div { dt { "Created" } dd { "{data.experiment.created_at}" } }
                        }
                        ExperimentSettings {
                            key: "{data.experiment.id}",
                            project_id: context.project_id.clone(),
                            experiment: data.experiment.clone(),
                            dataset: dataset.clone(),
                            on_changed: { let mut refresh = refresh; move |_| refresh += 1 },
                            on_deleted: {
                                let context = context.clone();
                                let navigator = navigator.clone();
                                move |_| {
                                    navigator.push(experiments_path(&context.project_id, "", String::new()));
                                }
                            },
                        }
                        section { class: "experiment-results", aria_label: "Experiment results",
                            div { class: "result-filters",
                                label { r#for: "result-status-filter", "Review status" }
                                select {
                                    id: "result-status-filter",
                                    value: status_filter.clone(),
                                    onchange: {
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        let experiment_id = experiment_id.clone();
                                        move |event| {
                                        let query = changed_query(&context, &[("status", Some(event.value())), ("page", None)]);
                                        navigator.push(experiments_path(&context.project_id, &format!("/{}", encode(&experiment_id)), query));
                                    } },
                                    option { value: "", "All statuses" }
                                    option { value: "needs-review", "Needs review" }
                                    option { value: "reviewed", "Reviewed" }
                                    option { value: "complete", "Complete" }
                                }
                            }
                            if data.results.results.is_empty() {
                                EmptyState { message: "No results yet".to_owned() }
                            } else {
                                div { class: "table-scroll",
                                    table { class: "experiment-results-table",
                                        thead { tr {
                                            th { "Item ID" }
                                            th { "Input" }
                                            th { "Output" }
                                            th { "Error" }
                                            th { "Status" }
                                            th { "Tags" }
                                            th { "Duration" }
                                        }}
                                        tbody {
                                            for result in &data.results.results {
                                                tr { key: "{result.id}",
                                                    td {
                                                        Link {
                                                            to: experiments_path(&context.project_id, &format!("/{}/items/{}", encode(&data.experiment.id), encode(&result.item_id)), String::new()),
                                                            "{result.item_id}"
                                                        }
                                                    }
                                                    td { pre { "{payload(&result.input)}" } }
                                                    td { pre { "{payload(&result.output)}" } }
                                                    td { pre { "{payload(&result.error)}" } }
                                                    td { "{result.status.as_deref().unwrap_or_default()}" }
                                                    td { "{result.tags.as_deref().unwrap_or_default().join(\", \")}" }
                                                    td { "{result.completed_at.as_deref().or(result.started_at.as_deref()).unwrap_or_default()}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            nav { class: "pagination", aria_label: "Result pages",
                                if page_number(&context) > 0 {
                                    button { r#type: "button", onclick: {
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        let experiment_id = experiment_id.clone();
                                        move |_| {
                                        let query = changed_query(&context, &[("page", Some((page_number(&context) - 1).to_string()))]);
                                        navigator.push(experiments_path(&context.project_id, &format!("/{}", encode(&experiment_id)), query));
                                    } }, "Previous" }
                                }
                                span { "Page ", "{data.results.pagination.page}", " of ", "{data.results.pagination.total}", " results" }
                                if data.results.pagination.has_more {
                                    button { r#type: "button", onclick: {
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        let experiment_id = experiment_id.clone();
                                        move |_| {
                                        let query = changed_query(&context, &[("page", Some((page_number(&context) + 1).to_string()))]);
                                        navigator.push(experiments_path(&context.project_id, &format!("/{}", encode(&experiment_id)), query));
                                    } }, "Next" }
                                }
                            }
                        }
                        if context.item_id.is_some() {
                            aside { class: "experiment-result-panel", aria_label: "Experiment result",
                                div { class: "panel-header",
                                    h2 { "Experiment result" }
                                    Link { to: experiment_path(&context.project_id, &data.experiment.id), "Close" }
                                }
                                if let Some(result) = selected {
                                    h3 { "Item {result.item_id}" }
                                    dl {
                                        div { dt { "Result ID" } dd { "{result.id}" } }
                                        div { dt { "Created" } dd { "{result.created_at}" } }
                                        div { dt { "Status" } dd { "{result.status.as_deref().unwrap_or_default()}" } }
                                    }
                                    section {
                                        h3 { "Input" }
                                        pre { "{payload(&result.input)}" }
                                    }
                                    section {
                                        h3 { "Output" }
                                        pre { "{payload(&result.output)}" }
                                    }
                                    if !result.error.is_null() {
                                        section {
                                            h3 { "Error" }
                                            pre { "{payload(&result.error)}" }
                                        }
                                    }
                                    section {
                                        h3 { "Ground truth" }
                                        pre { "{payload(&result.ground_truth.clone().unwrap_or(Value::Null))}" }
                                    }
                                    section {
                                        h3 { "Scores" }
                                        {
                                            let scores: Vec<Score> = data.scores.iter().filter(|score| {
                                                score.entity_id.as_deref() == Some(result.item_id.as_str())
                                            }).cloned().collect();
                                            if scores.is_empty() {
                                                rsx! { p { "—" } }
                                            } else {
                                                rsx! { ul {
                                                    for score in scores {
                                                        li { key: "{score.id}",
                                                            "{score.scorer_id.as_deref().unwrap_or_default()}: {score.score.map(|score| score.to_string()).unwrap_or_default()}"
                                                            if let Some(reason) = score.reason { " — {reason}" }
                                                            if let Some(error) = score.error { " — {error}" }
                                                        }
                                                    }
                                                }}
                                            }
                                        }
                                    }
                                    ResultEditor {
                                        key: "{result.id}",
                                        project_id: context.project_id.clone(),
                                        dataset: dataset.clone(),
                                        experiment: data.experiment.id.clone(),
                                        result,
                                        on_changed: { let mut refresh = refresh; move |_| refresh += 1 },
                                    }
                                } else {
                                    EmptyState { message: format!("No loaded result for item \"{}\".", context.item_id.as_deref().unwrap_or_default()) }
                                }
                            }
                        }
                    }
                }
                Some(Err(LoadError::NotFound)) => rsx! {
                    section { class: "parity-empty",
                        h1 { "Experiment not found" }
                        p { "No experiment with id \"{experiment_id}\"." }
                        Link { to: experiments_path(&context.project_id, "", String::new()), "Back to experiments" }
                    }
                },
                Some(Err(error)) => rsx! {
                    LoadErrorView { message: format!("Failed to load experiment: {error}"), retry: { let mut refresh = refresh; move |_| refresh += 1 } }
                },
                None => rsx! { p { class: "parity-loading", role: "status", "Loading experiment…" } },
            }
        }
    }
}
