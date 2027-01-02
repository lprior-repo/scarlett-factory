use super::*;

pub fn experiments_list(context: ScreenContext) -> Element {
    let key = experiment_request_key(&context);
    rsx! { ExperimentsList { key: "{key}", context } }
}

#[component]
fn ExperimentsList(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut creating = use_signal(|| false);
    let mut search = use_signal(|| context.first("q").unwrap_or_default().to_owned());
    let mut selected = use_signal(Vec::<String>::new);
    let mut delete_candidate = use_signal(|| None::<String>);
    let mut mutation_error = use_signal(|| None::<String>);
    let mut delete_pending = use_signal(|| false);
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
                    key: "new-experiment-{context.project_id}",
                    context: context.clone(),
                    initial: None,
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
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("dataset", Some(event.value())), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "", selected: dataset_filter.is_empty(), "All datasets" }
                    if let Some(Ok(data)) = experiments_snapshot.as_ref() {
                        for dataset in &data.datasets {
                            option {
                                key: "{dataset.id}",
                                value: "{dataset.id}",
                                selected: dataset.id == dataset_filter,
                                "{dataset.name}"
                            }
                        }
                        if !dataset_filter.is_empty()
                            && !data.datasets.iter().any(|dataset| dataset.id == dataset_filter)
                        {
                            option { value: "{dataset_filter}", selected: true, "{dataset_filter}" }
                        }
                    }
                }
                label { r#for: "experiment-target-type-filter", "Target type" }
                select {
                    id: "experiment-target-type-filter",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("targetType", Some(event.value())), ("targetId", None), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "", selected: target_type_filter.is_empty(), "All target types" }
                    for (value, label) in TARGET_TYPES {
                        option {
                            key: "{value}",
                            value: "{value}",
                            selected: target_type_filter == value,
                            "{label}"
                        }
                    }
                    option { value: "processor", selected: target_type_filter == "processor", "Processor" }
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
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("sort", Some(event.value())), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "createdAt", selected: sort_filter == "createdAt", "Date" }
                    option { value: "status", selected: sort_filter == "status", "Status" }
                }
                label { r#for: "experiment-direction", "Direction" }
                select {
                    id: "experiment-direction",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                        let query = changed_query(&context, &[("dir", Some(event.value())), ("page", None)]);
                        navigator.push(experiments_path(&context.project_id, "", query));
                    } },
                    option { value: "DESC", selected: direction_filter == "DESC", "Descending" }
                    option { value: "ASC", selected: direction_filter == "ASC", "Ascending" }
                }
            }
            if let Some(message) = mutation_error.read().as_ref() {
                div { class: "screen-error", role: "alert",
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
                                                            move |_| delete_candidate.set(Some(id.clone()))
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
                None => rsx! { p { class: "screen-loading", role: "status", aria_label: "Loading experiments", "Loading experiments…" } },
            }
            if let Some(id) = delete_candidate.read().clone() {
                section { class: "confirm-dialog", role: "alertdialog", aria_label: "Delete Experiment",
                    h2 { "Delete Experiment" }
                    p { "Its results and traces will be deleted too. This can't be undone." }
                    if let Some(message) = mutation_error.read().as_ref() {
                        p { class: "screen-error", role: "alert", "{message}" }
                    }
                    button {
                        r#type: "button",
                        disabled: *delete_pending.read(),
                        onclick: move |_| {
                            delete_candidate.set(None);
                            mutation_error.set(None);
                        },
                        "Cancel"
                    }
                    button {
                        r#type: "button",
                        disabled: *delete_pending.read(),
                        onclick: {
                            let project_id = context.project_id.clone();
                            move |_| {
                            if *delete_pending.read() {
                                return;
                            }
                            delete_pending.set(true);
                            let id = id.clone();
                            let project_id = project_id.clone();
                            mutation_error.set(None);
                            spawn(async move {
                                let result = api::delete_experiment(&project_id, &id).await;
                                delete_pending.set(false);
                                match result {
                                    Ok(()) => {
                                        delete_candidate.set(None);
                                        selected.write().retain(|selected| selected != &id);
                                        refresh += 1;
                                    }
                                    Err(error) => mutation_error.set(Some(format!("Failed to delete experiment: {error}. Retry or cancel."))),
                                }
                            });
                            }
                        },
                        if *delete_pending.read() {
                            "Deleting…"
                        } else if mutation_error.read().is_some() {
                            "Retry delete"
                        } else {
                            "Delete experiment"
                        }
                    }
                }
            }
        }
    }
}
