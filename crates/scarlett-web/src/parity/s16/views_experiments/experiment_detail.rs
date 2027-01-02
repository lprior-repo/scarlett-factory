use super::*;
use super::experiment_compare::result_duration;

#[component]
pub(crate) fn RenameExperimentDialog(
    project_id: String,
    dataset: String,
    experiment: Experiment,
    on_cancel: EventHandler<()>,
    on_renamed: EventHandler<()>,
) -> Element {
    let mut name = use_signal(|| experiment.display_name().to_owned());
    let mut description = use_signal(|| experiment.description.clone().unwrap_or_default());
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    rsx! {
        section { class: "confirm-dialog", role: "dialog", aria_label: "Rename experiment",
            h2 { "Rename experiment" }
            form { onsubmit: move |event| {
                event.prevent_default();
                if name.read().trim().is_empty() || *pending.read() {
                    return;
                }
                let body = experiment_patch(name.read().trim(), experiment.name.as_deref(), description.read().trim(), experiment.description.as_deref());
                let project_id = project_id.clone();
                let dataset = dataset.clone();
                let experiment_id = experiment.id.clone();
                let clear_description = description.read().trim().is_empty() && experiment.description.is_some();
                pending.set(true);
                error.set(None);
                spawn(async move {
                    let path = format!("/api/datasets/{}/experiments/{}", encode(&dataset), encode(&experiment_id));
                    let result = patch::<Experiment>(&project_id, &path, &body).await;
                    pending.set(false);
                    match result {
                        Ok(updated) if clear_description && updated.description.is_some() => {
                            error.set(Some("The server did not clear the description. Retry or leave the dialog open; the change was not confirmed.".to_owned()));
                        }
                        Ok(_) => on_renamed.call(()),
                        Err(failure) => error.set(Some(format!("Failed to rename experiment: {failure}. Retry or cancel."))),
                    }
                });
            },
                label { r#for: "compare-rename-name", "Name" }
                input { id: "compare-rename-name", required: true, value: name.read().clone(), oninput: move |event| name.set(event.value()) }
                label { r#for: "compare-rename-description", "Description" }
                textarea { id: "compare-rename-description", value: description.read().clone(), oninput: move |event| description.set(event.value()) }
                if let Some(message) = error.read().as_ref() {
                    p { class: "parity-error", role: "alert", "{message}" }
                }
                div { class: "form-actions",
                    button { r#type: "button", disabled: *pending.read(), onclick: move |_| on_cancel.call(()), "Cancel" }
                    button { r#type: "submit", disabled: *pending.read() || name.read().trim().is_empty(), if error.read().is_some() { "Retry save" } else { "Save changes" } }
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
    let submit_project_id = project_id.clone();
    let original_name = experiment.name.clone();
    let original_description = experiment.description.clone();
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
                    let body = experiment_patch(&name, original_name.as_deref(), &description, original_description.as_deref());
                    let clear_description = description.is_empty() && original_description.is_some();
                    let dataset = dataset.clone();
                    let experiment_id = submit_experiment_id.clone();
                    let project_id = submit_project_id.clone();
                    pending.set(true);
                    error.set(None);
                    spawn(async move {
                        let path = format!("/api/datasets/{}/experiments/{}", encode(&dataset), encode(&experiment_id));
                        let result = patch::<Experiment>(&project_id, &path, &body).await;
                        pending.set(false);
                        match result {
                            Ok(updated) if clear_description && updated.description.is_some() => {
                                error.set(Some("The server did not clear the description; the change was not confirmed. Retry or edit the form.".to_owned()));
                            }
                            Ok(_) => on_changed.call(()),
                            Err(failure) => error.set(Some(format!("Failed to rename experiment: {failure}. Retry or edit the form."))),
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
                button { r#type: "submit", disabled: *pending.read() || name.read().trim().is_empty(), if error.read().is_some() { "Retry save" } else { "Save changes" } }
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
    let baseline = result.clone();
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
                let status = status.read().trim().to_owned();
                let tags = tags.read().split(',').map(str::trim).filter(|tag| !tag.is_empty()).map(str::to_owned).collect::<Vec<_>>();
                let comment = comment.read().trim().to_owned();
                let body = result_patch(&baseline, &status, &tags, &comment);
                if body.as_object().is_some_and(Map::is_empty) {
                    on_changed.call(());
                    return;
                }
                let dataset = dataset.clone();
                let experiment = experiment.clone();
                let result_id = result_id.clone();
                let project_id = editor_project_id.clone();
                pending.set(true);
                error.set(None);
                spawn(async move {
                    let updated = api::update_result(&project_id, &dataset, &experiment, &result_id, &body).await;
                    pending.set(false);
                    match updated {
                        Ok(_) => on_changed.call(()),
                        Err(failure) => error.set(Some(format!("Failed to update result: {failure}. Retry or edit the form."))),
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
            input { id: "result-tags-{result_label}", placeholder: "tag, another-tag", value: tags.read().clone(), oninput: move |event| tags.set(event.value()) }
            label { r#for: "result-comment-{result_label}", "Comment" }
            textarea { id: "result-comment-{result_label}", value: comment.read().clone(), oninput: move |event| comment.set(event.value()) }
            button { r#type: "submit", disabled: *pending.read(), if *pending.read() { "Saving…" } else if error.read().is_some() { "Retry save" } else { "Save review" } }
            if let Some(message) = error.read().as_ref() {
                p { class: "parity-error", role: "alert", "{message}" }
            }
        }
    }
}

pub fn experiment_detail(context: ScreenContext) -> Element {
    let key = experiment_request_key(&context);
    rsx! { ExperimentDetail { key: "{key}", context } }
}

#[component]
fn ExperimentDetail(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut results_refresh = use_signal(|| 0_u64);
    let mut rerunning = use_signal(|| false);
    let experiment_id = context.experiment_id.clone().unwrap_or_default();
    let resource_context = context.clone();
    let resource_project_id = context.project_id.clone();
    let detail = use_resource(move || {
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
            Ok::<_, LoadError>((experiment, dataset))
        }
    });
    let results_resource_context = context.clone();
    let results_resource_project_id = context.project_id.clone();
    let results = use_resource(move || {
        let _ = results_refresh();
        let loaded = detail.read().clone();
        let resource_context = results_resource_context.clone();
        let resource_project_id = results_resource_project_id.clone();
        async move {
            let Some(Ok((experiment, dataset))) = loaded else {
                return None;
            };
            let id = experiment.id.clone();
            let status = result_status(&resource_context).map(str::to_owned);
            let page = page_number(&resource_context);
            let (result_page, scores) = futures::join!(
                api::experiment_results(
                    &resource_project_id,
                    &dataset,
                    &id,
                    page,
                    status.as_deref()
                ),
                api::run_scores(&resource_project_id, &id)
            );
            Some(match result_page {
                Ok(results) => {
                    let (scores, scores_error) = match scores {
                        Ok(scores) => (scores, None),
                        Err(error) => (Vec::new(), Some(error)),
                    };
                    Ok(ResultsData {
                        results,
                        scores,
                        scores_error,
                    })
                }
                Err(error) => Err(error),
            })
        }
    });
    let mut polling_detail = detail;
    let mut polling_results = results;
    use_future(move || async move {
        loop {
            let promise = js_sys::Promise::new(&mut |resolve, _| {
                let _ = web_sys::window().map(|window| {
                    window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 2_000)
                });
            });
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
            let action = {
                let snapshot = polling_detail.read();
                poll_action(polling_detail.state()(), &snapshot)
            };
            match action {
                PollAction::Stop => break,
                PollAction::Wait => {}
                PollAction::Refresh => {
                    polling_detail.restart();
                    polling_results.restart();
                }
            }
        }
    });
    let detail_snapshot = detail.read().clone();
    let results_snapshot = results.read().clone();
    let status_filter = result_status(&context).unwrap_or_default().to_owned();
    rsx! {
        main { class: "experiment-detail-page",
            header { class: "page-header",
                Link { to: experiments_path(&context.project_id, "", String::new()), "Back to experiments" }
                match &detail_snapshot {
                    Some(Ok((experiment, _))) => rsx! {
                        h1 { "{experiment.display_name()}" }
                        p { span { class: status_class(&experiment.status), "{status_label(&experiment.status)}" } }
                    },
                    _ => rsx! { h1 { "Experiment" } },
                }
            }
            match &detail_snapshot {
                Some(Ok((experiment, dataset))) => {
                    let active = !experiment.settled();
                    rsx! {
                        dl { class: "experiment-summary",
                            div { dt { "Experiment ID" } dd { "{experiment.id}" } }
                            div { dt { "Target" } dd { "{target_label(experiment.target_type.as_deref())}" } dd { "{experiment.target_id.as_deref().unwrap_or_default()}" } }
                            div { dt { "Items" } dd { "{experiment.total_items}" } }
                            div { dt { "Processed" } dd { "{experiment.succeeded_count}" } }
                            div { dt { "Errored" } dd { "{experiment.failed_count}" } }
                            div { dt { "Created" } dd { "{experiment.created_at}" } }
                        }
                        if active {
                            p { class: "parity-loading", role: "status", "Run in progress: {experiment.succeeded_count + experiment.failed_count} of {experiment.total_items} items processed. Refreshing every 2 seconds." }
                        }
                        div { class: "form-actions",
                            button {
                                r#type: "button",
                                disabled: active,
                                title: if active { "Rerun is available after the run settles" } else { "Rerun with this experiment's configuration" },
                                onclick: move |_| rerunning.set(true),
                                "Rerun experiment"
                            }
                        }
                        if *rerunning.read() {
                            NewExperimentForm {
                                key: "rerun-{experiment.id}",
                                context: context.clone(),
                                datasets: Vec::new(),
                                initial: Some(experiment.clone()),
                                on_cancel: move |_| rerunning.set(false),
                                on_created: {
                                    let context = context.clone();
                                    let navigator = navigator.clone();
                                    move |id: String| {
                                        rerunning.set(false);
                                        navigator.push(experiment_path(&context.project_id, &id));
                                    }
                                },
                            }
                        }
                        ExperimentSettings {
                            key: "{experiment.id}",
                            project_id: context.project_id.clone(),
                            experiment: experiment.clone(),
                            dataset: dataset.clone(),
                            on_changed: move |()| { refresh += 1; results_refresh += 1; },
                            on_deleted: {
                                let context = context.clone();
                                let navigator = navigator.clone();
                                move |()| {
                                    navigator.push(experiments_path(&context.project_id, "", String::new()));
                                }
                            }
                        }
                        section { class: "experiment-results", aria_label: "Experiment results",
                            div { class: "result-filters",
                                label { r#for: "result-status-filter", "Review status" }
                                select {
                                    id: "result-status-filter",
                                    onchange: {
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        let experiment_id = experiment_id.clone();
                                        move |event| {
                                            let query = changed_query(&context, &[("status", Some(event.value())), ("page", None)]);
                                            navigator.push(experiments_path(&context.project_id, &format!("/{}", encode(&experiment_id)), query));
                                        }
                                    },
                                    option { value: "", selected: status_filter.is_empty(), "All statuses" }
                                    option { value: "needs-review", selected: status_filter == "needs-review", "Needs review" }
                                    option { value: "reviewed", selected: status_filter == "reviewed", "Reviewed" }
                                    option { value: "complete", selected: status_filter == "complete", "Complete" }
                                }
                            }
                            match &results_snapshot {
                                Some(Some(Ok(data))) => {
                                    let selected = context.item_id.as_ref().and_then(|item_id| {
                                        data.results.results.iter().find(|result| &result.item_id == item_id).cloned()
                                    });
                                    rsx! {
                                        if let Some(error) = &data.scores_error {
                                            LoadErrorView {
                                                message: format!("Results loaded, but scores failed to load: {error}"),
                                                retry: move |_| results_refresh += 1,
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
                                                                td { Link { to: result_item_path(&context, &experiment.id, &result.item_id), "{result.item_id}" } }
                                                                td { pre { "{payload(&result.input)}" } }
                                                                td { pre { "{payload(&result.output)}" } }
                                                                td { pre { "{payload(&result.error)}" } }
                                                                td { "{result.status.as_deref().unwrap_or_default()}" }
                                                                td { "{result.tags.as_deref().unwrap_or_default().join(\", \")}" }
                                                                td { "{result_duration(std::slice::from_ref(result)).unwrap_or_else(|| result.completed_at.as_deref().or(result.started_at.as_deref()).unwrap_or_default().to_owned())}" }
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
                                                    }
                                                }, "Previous" }
                                            }
                                            span { "Page {data.results.pagination.page} of {data.results.pagination.total} results" }
                                            if data.results.pagination.has_more {
                                                button { r#type: "button", onclick: {
                                                    let context = context.clone();
                                                    let navigator = navigator.clone();
                                                    let experiment_id = experiment_id.clone();
                                                    move |_| {
                                                        let query = changed_query(&context, &[("page", Some((page_number(&context) + 1).to_string()))]);
                                                        navigator.push(experiments_path(&context.project_id, &format!("/{}", encode(&experiment_id)), query));
                                                    }
                                                }, "Next" }
                                            }
                                        }
                                        if context.item_id.is_some() {
                                            aside { class: "experiment-result-panel", aria_label: "Experiment result",
                                                div { class: "panel-header",
                                                    h2 { "Experiment result" }
                                                    Link { to: {
                                                        let query = changed_query(&context, &[("item", None)]);
                                                        experiments_path(&context.project_id, &format!("/{}", encode(&experiment.id)), query)
                                                    }, "Close" }
                                                }
                                                if let Some(result) = selected {
                                                    h3 { "Item {result.item_id}" }
                                                    dl {
                                                        div { dt { "Result ID" } dd { "{result.id}" } }
                                                        div { dt { "Created" } dd { "{result.created_at}" } }
                                                        div { dt { "Status" } dd { "{result.status.as_deref().unwrap_or_default()}" } }
                                                        div { dt { "Tags" } dd { "{result.tags.as_deref().unwrap_or_default().join(\", \")}" } }
                                                        div { dt { "Comment" } dd { "{result.comment.as_deref().unwrap_or_default()}" } }
                                                        if let Some(trace_id) = &result.trace_id {
                                                            div { dt { "Trace ID" } dd { "{trace_id}" } }
                                                        }
                                                    }
                                                    section { h3 { "Input" } pre { "{payload(&result.input)}" } }
                                                    section { h3 { "Output" } pre { "{payload(&result.output)}" } }
                                                    if !result.error.is_null() {
                                                        section { h3 { "Error" } pre { "{payload(&result.error)}" } }
                                                    }
                                                    section { h3 { "Ground truth" } pre { "{payload(&result.ground_truth.clone().unwrap_or(Value::Null))}" } }
                                                    section {
                                                        h3 { "Scores" }
                                                        {
                                                            let item_id = result.item_id.clone();
                                                            let scores = data.scores.iter().filter(|score| {
                                                                score.entity_id.as_deref() == Some(item_id.as_str()) || score.dataset_item_id.as_deref() == Some(item_id.as_str())
                                                            }).cloned().collect::<Vec<_>>();
                                                            if scores.is_empty() {
                                                                rsx! { p { "—" } }
                                                            } else {
                                                                rsx! { ul {
                                                                    for score in scores {
                                                                        li { key: "{score.id}",
                                                                            "{score.scorer_id.as_deref().unwrap_or_default()}: {score.score.map(|score| score.to_string()).unwrap_or_else(|| \"—\".to_owned())}"
                                                                            if let Some(reason) = score.reason { " — {reason}" }
                                                                            if let Some(error) = score.error { span { class: "parity-error", " — {error}" } }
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
                                                        experiment: experiment.id.clone(),
                                                        result,
                                                        on_changed: move |()| { refresh += 1; results_refresh += 1; },
                                                    }
                                                } else {
                                                    EmptyState { message: format!("No loaded result for item \"{}\". It may be on another page or excluded by the status filter.", context.item_id.as_deref().unwrap_or_default()) }
                                                    button { r#type: "button", onclick: move |_| results_refresh += 1, "Retry loading results" }
                                                }
                                            }
                                        }
                                    }
                                }
                                Some(Some(Err(error))) => rsx! {
                                    LoadErrorView { message: format!("Failed to load experiment results: {error}"), retry: move |_| results_refresh += 1 }
                                },
                                Some(None) | None => rsx! { p { class: "parity-loading", role: "status", "Loading experiment results…" } },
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
                    LoadErrorView { message: format!("Failed to load experiment: {error}"), retry: move |_| refresh += 1 }
                },
                None => rsx! { p { class: "parity-loading", role: "status", "Loading experiment…" } },
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PollAction {
    Refresh,
    Wait,
    Stop,
}

fn poll_action(
    state: UseResourceState,
    snapshot: &Option<Result<(Experiment, String), LoadError>>,
) -> PollAction {
    if state == UseResourceState::Pending {
        return PollAction::Wait;
    }
    match snapshot {
        Some(Ok((experiment, _))) if experiment.settled() => PollAction::Stop,
        Some(Err(_)) => PollAction::Stop,
        None => PollAction::Stop,
        _ => PollAction::Refresh,
    }
}

#[cfg(test)]
mod polling_tests {
    use super::*;

    fn settled_experiment() -> Experiment {
        Experiment {
            status: "completed".to_owned(),
            ..Experiment::default()
        }
    }

    fn running_experiment() -> Experiment {
        Experiment {
            status: "running".to_owned(),
            total_items: 2,
            succeeded_count: 0,
            ..Experiment::default()
        }
    }

    #[test]
    fn an_in_flight_load_is_not_cancelled_by_the_next_tick() {
        let stale = Some(Ok((running_experiment(), "dataset".to_owned())));
        assert_eq!(
            poll_action(UseResourceState::Pending, &stale),
            PollAction::Wait,
            "a slow cold load must be allowed to finish instead of being restarted"
        );
    }

    #[test]
    fn a_loaded_running_experiment_refreshes_and_a_settled_one_stops() {
        let running = Some(Ok((running_experiment(), "dataset".to_owned())));
        assert_eq!(
            poll_action(UseResourceState::Ready, &running),
            PollAction::Refresh
        );
        let settled = Some(Ok((settled_experiment(), "dataset".to_owned())));
        assert_eq!(
            poll_action(UseResourceState::Ready, &settled),
            PollAction::Stop
        );
    }

    #[test]
    fn a_failed_load_stops_polling_instead_of_refreshing_a_broken_page() {
        let failed = Some(Err(LoadError::NotFound));
        assert_eq!(poll_action(UseResourceState::Ready, &failed), PollAction::Stop);
        assert_eq!(poll_action(UseResourceState::Ready, &None), PollAction::Stop);
    }
}
