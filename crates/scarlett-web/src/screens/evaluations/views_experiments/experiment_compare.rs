use super::*;
use super::experiment_detail::RenameExperimentDialog;

pub fn compare_experiments(context: ScreenContext) -> Element {
    let key = experiment_request_key(&context);
    rsx! { CompareExperiments { key: "{key}", context } }
}

fn stored_hidden_metrics() -> BTreeSet<String> {
    web_sys::window()
        .and_then(|window| window.local_storage().ok().flatten())
        .and_then(|storage| {
            storage
                .get_item("scarlett.experiment.hiddenMetrics")
                .ok()
                .flatten()
        })
        .map(|value| {
            value
                .split(',')
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn store_hidden_metrics(hidden: &BTreeSet<String>) {
    if let Some(storage) =
        web_sys::window().and_then(|window| window.local_storage().ok().flatten())
    {
        let _ = storage.set_item(
            "scarlett.experiment.hiddenMetrics",
            &hidden.iter().cloned().collect::<Vec<_>>().join(","),
        );
    }
}

fn timestamp_millis(value: &str) -> Option<f64> {
    let value = js_sys::Date::parse(value);
    value.is_finite().then_some(value)
}

pub(crate) fn result_duration(results: &[ExperimentResult]) -> Option<String> {
    let durations = results
        .iter()
        .filter_map(|result| {
            Some(
                timestamp_millis(result.completed_at.as_deref()?)?
                    - timestamp_millis(result.started_at.as_deref()?)?,
            )
        })
        .filter(|duration| *duration >= 0.0)
        .collect::<Vec<_>>();
    (!durations.is_empty()).then(|| {
        let milliseconds = durations.iter().sum::<f64>() / durations.len() as f64;
        format!("{:.2}s", milliseconds / 1000.0)
    })
}

fn score_delta(value: Option<f64>, baseline: Option<f64>) -> String {
    match (value, baseline) {
        (Some(value), Some(baseline)) => format!("{value:.3} ({:+.3})", value - baseline),
        (Some(value), None) => format!("{value:.3}"),
        _ => "—".to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MetricRow {
    key: String,
    label: String,
    values: Vec<String>,
}

fn comparison_metric_rows(data: &CompareData, hidden: &BTreeSet<String>) -> Vec<MetricRow> {
    let mut rows = vec![MetricRow {
        key: "status".to_owned(),
        label: "Status".to_owned(),
        values: data
            .experiments
            .iter()
            .map(|experiment| status_label(&experiment.status).to_owned())
            .collect(),
    }];
    if metric_visible(hidden, "average") {
        let averages = data
            .experiments
            .iter()
            .map(|experiment| {
                average_score(
                    data.scores
                        .get(&experiment.id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>();
        rows.push(MetricRow {
            key: "average".to_owned(),
            label: "Average score".to_owned(),
            values: averages
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    if index == 0 {
                        score_delta(*value, None)
                    } else {
                        score_delta(*value, averages[0])
                    }
                })
                .collect(),
        });
    }
    if metric_visible(hidden, "errors") {
        rows.push(MetricRow {
            key: "errors".to_owned(),
            label: "Errors".to_owned(),
            values: data
                .experiments
                .iter()
                .map(|experiment| experiment.failed_count.to_string())
                .collect(),
        });
    }
    if metric_visible(hidden, "duration") {
        rows.push(MetricRow {
            key: "duration".to_owned(),
            label: "Average duration".to_owned(),
            values: data
                .experiments
                .iter()
                .map(|experiment| {
                    result_duration(
                        data.results
                            .get(&experiment.id)
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                    )
                    .unwrap_or_else(|| "—".to_owned())
                })
                .collect(),
        });
    }
    let scorers = data
        .scores
        .values()
        .flatten()
        .filter_map(|score| score.scorer_id.clone())
        .collect::<BTreeSet<_>>();
    for scorer in scorers {
        let key = format!("scorer:{scorer}");
        if !metric_visible(hidden, &key) {
            continue;
        }
        let averages = data
            .experiments
            .iter()
            .map(|experiment| {
                let scores = data
                    .scores
                    .get(&experiment.id)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let matching = scores
                    .iter()
                    .filter(|score| score.scorer_id.as_deref() == Some(&scorer))
                    .cloned()
                    .collect::<Vec<_>>();
                average_score(&matching)
            })
            .collect::<Vec<_>>();
        rows.push(MetricRow {
            key,
            label: format!("Scorer {scorer}"),
            values: averages
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    if index == 0 {
                        score_delta(*value, None)
                    } else {
                        score_delta(*value, averages[0])
                    }
                })
                .collect(),
        });
    }
    rows
}

#[component]
fn CompareExperiments(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut hidden_metrics = use_signal(stored_hidden_metrics);
    let mut rename_candidate = use_signal(|| None::<Experiment>);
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
    let comparison = use_resource(move || {
        let _ = refresh();
        let resource_context = resource_context.clone();
        let resource_project_id = resource_project_id.clone();
        let resource_dataset = resource_dataset.clone();
        let resource_baseline = resource_baseline.clone();
        let resource_contenders = resource_contenders.clone();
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
            let loaded = futures::future::join_all(ids.iter().map(|id| {
                let project_id = resource_project_id.clone();
                let dataset = resource_dataset.clone();
                let id = id.clone();
                async move {
                    let (results, scores) = futures::join!(
                        api::all_experiment_results(&project_id, &dataset, &id),
                        api::run_scores(&project_id, &id)
                    );
                    Ok::<_, LoadError>((id, results?, scores?))
                }
            }))
            .await;
            let mut results = BTreeMap::new();
            let mut scores = BTreeMap::new();
            for loaded in loaded {
                let (id, experiment_results, experiment_scores) = loaded?;
                results.insert(id.clone(), experiment_results);
                scores.insert(id, experiment_scores);
            }
            let _ = resource_context;
            Ok(Some(CompareData {
                experiments,
                comparison: result,
                results,
                scores,
            }))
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
            } else {
                match &comparison_snapshot {
                    Some(Ok(Some(data))) => {
                        let rows = comparison_metric_rows(data, &hidden_metrics.read());
                        let metric_keys = std::iter::once("average".to_owned())
                            .chain(std::iter::once("errors".to_owned()))
                            .chain(std::iter::once("duration".to_owned()))
                            .chain(data.scores.values().flatten().filter_map(|score| score.scorer_id.clone()).map(|id| format!("scorer:{id}"))).collect::<BTreeSet<_>>();
                        rsx! {
                            p { "Comparing {data.experiments.len()} experiments" }
                            details { class: "comparison-metrics",
                                summary { "Metrics" }
                                for key in metric_keys {
                                    label { key: "{key}",
                                        input {
                                            r#type: "checkbox",
                                            checked: metric_visible(&hidden_metrics.read(), &key),
                                            onchange: move |event| {
                                                let mut next = hidden_metrics.read().clone();
                                                toggle_metric(&mut next, &key, event.checked());
                                                store_hidden_metrics(&next);
                                                hidden_metrics.set(next);
                                            },
                                        }
                                        if key == "average" { "Average score" } else if key == "errors" { "Errors" } else if key == "duration" { "Average duration" } else { "{key}" }
                                    }
                                }
                            }
                            div { class: "table-scroll",
                                table { class: "comparison-table",
                                    thead {
                                        tr {
                                            th { "Items" }
                                            for (index, experiment) in data.experiments.iter().enumerate() {
                                                th { key: "{experiment.id}",
                                                    div { "{experiment.display_name()}" }
                                                    div { if data.comparison.baseline_id == experiment.id { "Baseline" } else { "Contender {index}" } }
                                                    button { r#type: "button", onclick: {
                                                        let experiment = experiment.clone();
                                                        move |_| rename_candidate.set(Some(experiment.clone()))
                                                    }, "Rename" }
                                                    if data.comparison.baseline_id != experiment.id {
                                                        button { r#type: "button", onclick: {
                                                            let context = context.clone();
                                                            let dataset = dataset.clone();
                                                            let navigator = navigator.clone();
                                                            let experiment_id = experiment.id.clone();
                                                            let experiments = data.experiments.clone();
                                                            move |_| {
                                                                let next_baseline = experiment_id.clone();
                                                                let mut next_contenders = experiments.iter().filter(|item| item.id != next_baseline).map(|item| item.id.clone()).collect::<Vec<_>>();
                                                                navigator.push(comparison_path(&context, &dataset, &next_baseline, &next_contenders));
                                                            }
                                                        }, "Set as baseline" }
                                                    }
                                                }
                                            }
                                        }
                                        for row in rows {
                                            tr { key: "{row.key}", aria_label: "Summary {row.label}",
                                                th { "{row.label}" }
                                                for (index, value) in row.values.iter().enumerate() {
                                                    td { key: "{data.experiments[index].id}", "{value}" }
                                                }
                                            }
                                        }
                                    }
                                    tbody {
                                        for item in &data.comparison.items {
                                            tr { key: "{item.item_id}", aria_label: "{item.item_id}",
                                                th {
                                                    div { "Item ID: {item.item_id}" }
                                                    details { summary { "Input" } pre { "{payload(&item.input)}" } }
                                                    details { summary { "Ground truth" } pre { "{payload(&item.ground_truth)}" } }
                                                }
                                                for experiment in &data.experiments {
                                                    td { key: "{experiment.id}",
                                                        match item.results.get(&experiment.id) {
                                                            Some(Some(result)) => rsx! {
                                                                details { open: true, summary { "Output" } pre { "{payload(&result.output)}" } }
                                                                if !result.scores.is_empty() {
                                                                    ul { aria_label: "Scores",
                                                                        for (scorer, score) in &result.scores {
                                                                            li { key: "{scorer}",
                                                                                "{scorer}: {score.map(|score| score.to_string()).unwrap_or_else(|| \"—\".to_owned())}"
                                                                                {
                                                                                    let reason = data.scores.get(&experiment.id).map(Vec::as_slice).unwrap_or_default().iter().find(|candidate| {
                                                                                        candidate.scorer_id.as_deref() == Some(scorer)
                                                                                            && (candidate.entity_id.as_deref() == Some(item.item_id.as_str()) || candidate.dataset_item_id.as_deref() == Some(item.item_id.as_str()))
                                                                                    });
                                                                                    if let Some(score) = reason {
                                                                                        rsx! {
                                                                                            if let Some(reason) = &score.reason { span { " — {reason}" } }
                                                                                            if let Some(error) = &score.error { span { class: "screen-error", " — {error}" } }
                                                                                        }
                                                                                    } else {
                                                                                        rsx! {}
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                {
                                                                    let review = data.results.get(&experiment.id).map(Vec::as_slice).unwrap_or_default().iter().find(|candidate| candidate.item_id == item.item_id);
                                                                    if let Some(review) = review {
                                                                        rsx! { p { "Review: {review.status.as_deref().unwrap_or(\"—\")}; Tags: {review.tags.as_deref().unwrap_or_default().join(\", \")}" } }
                                                                    } else {
                                                                        rsx! {}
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
                        }
                    },
                    Some(Ok(None)) => rsx! { EmptyState { message: "Select two to ten experiments to compare.".to_owned() } },
                    Some(Err(error)) => rsx! { LoadErrorView { message: format!("Failed to load comparison, results, or scores: {error}"), retry: { let mut refresh = refresh; move |_| refresh += 1 } } },
                    None => rsx! { p { class: "screen-loading", role: "status", "Loading comparison…" } },
                }
            }
            if let Some(experiment) = rename_candidate.read().clone() {
                RenameExperimentDialog {
                    key: "{experiment.id}",
                    project_id: context.project_id.clone(),
                    dataset: dataset.clone(),
                    experiment,
                    on_cancel: move |_| rename_candidate.set(None),
                    on_renamed: move |_| { rename_candidate.set(None); refresh += 1; },
                }
            }
        }
    }
}
