use super::*;

#[component]
pub fn NewExperimentForm(
    context: ScreenContext,
    datasets: Vec<Dataset>,
    initial: Option<Experiment>,
    on_cancel: EventHandler<()>,
    on_created: EventHandler<String>,
) -> Element {
    let initial_dataset = initial
        .as_ref()
        .and_then(|experiment| experiment.dataset_id.clone())
        .or_else(|| context.first("dataset").map(str::to_owned))
        .or_else(|| context.dataset_id.clone())
        .unwrap_or_default();
    let mut dataset = use_signal(|| initial_dataset);
    let mut name = use_signal(|| {
        initial.as_ref().map_or_else(String::new, |experiment| {
            format!("{} (rerun)", experiment.display_name())
        })
    });
    let mut description = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.description.clone())
            .unwrap_or_default()
    });
    let mut target_type = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.target_type.clone())
            .or_else(|| {
                context
                    .first("targetType")
                    .filter(|value| TARGET_TYPES.iter().any(|(target, _)| target == value))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "agent".to_owned())
    });
    let mut target_id = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.target_id.clone())
            .or_else(|| context.first("targetId").map(str::to_owned))
            .unwrap_or_default()
    });
    let mut version = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.dataset_version)
            .map(|value| value.to_string())
            .unwrap_or_default()
    });
    let mut request_context = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.request_context.as_ref())
            .and_then(|value| value.as_object())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
            .unwrap_or_default()
    });
    let mut agent_version = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.agent_version.clone())
            .unwrap_or_default()
    });
    let mut scorer_ids = use_signal(|| {
        initial
            .as_ref()
            .and_then(|experiment| experiment.scorer_ids.clone())
            .unwrap_or_default()
            .join(", ")
    });
    let mut variant_id = use_signal(String::new);
    let mut goal_id = use_signal(String::new);
    let active = initial
        .as_ref()
        .is_some_and(|experiment| !experiment.settled());
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let can_submit = !active
        && !dataset.read().is_empty()
        && !name.read().trim().is_empty()
        && !target_id.read().trim().is_empty()
        && (variant_id.read().trim().is_empty() || !goal_id.read().trim().is_empty())
        && !*pending.read();
    rsx! {
        form {
            class: "experiment-create-form",
            aria_label: if initial.is_some() { "Rerun experiment" } else { "New experiment" },
            onsubmit: move |event| {
                event.prevent_default();
                if !can_submit {
                    return;
                }
                let parsed_version = match version.read().trim() {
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
                let draft = ExperimentDraft {
                    name: name.read().trim().to_owned(),
                    description: description.read().trim().to_owned(),
                    target_type: target_type.read().clone(),
                    target_id: target_id.read().trim().to_owned(),
                    version: parsed_version,
                    request_context,
                    agent_version: agent_version.read().trim().to_owned(),
                    scorer_ids: scorer_ids.read().split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned).collect(),
                };
                let mut body = draft.body();
                if !variant_id.read().trim().is_empty() {
                    body["grouping"] = serde_json::json!({
                        "variantId": variant_id.read().trim(),
                        "goalId": goal_id.read().trim(),
                    });
                }
                let dataset = dataset.read().clone();
                let project_id = context.project_id.clone();
                pending.set(true);
                error.set(None);
                spawn(async move {
                    let path = format!("/api/datasets/{}/experiments", encode(&dataset));
                    let result = post::<ExperimentSummary>(&project_id, &path, &body).await;
                    pending.set(false);
                    match result {
                        Ok(summary) => on_created.call(summary.experiment_id),
                        Err(failure) => error.set(Some(format!("Failed to start experiment: {failure}"))),
                    }
                });
            },
            h2 { if initial.is_some() { "Rerun experiment" } else { "New experiment" } }
            p { "Run every item in a dataset through an agent, workflow or scorer." }
            if active {
                p { class: "screen-error", role: "status", "This experiment is still running or pending. Rerun is available after it settles." }
            }
            label { r#for: "experiment-dataset", "Dataset" }
            select {
                id: "experiment-dataset",
                required: true,
                disabled: initial.is_some(),
                onchange: move |event| dataset.set(event.value()),
                option { value: "", selected: dataset.read().is_empty(), "Select a dataset" }
                for item in &datasets {
                    option {
                        key: "{item.id}",
                        value: "{item.id}",
                        selected: dataset.read().as_str() == item.id.as_str(),
                        "{item.name}"
                    }
                }
                if datasets.is_empty() && !dataset.read().is_empty() {
                    option {
                        key: "{dataset}",
                        value: "{dataset}",
                        selected: true,
                        "{dataset}"
                    }
                }
            }
            label { r#for: "experiment-variant", "Variant ID (optional)" }
            input { id: "experiment-variant", value: variant_id.read().clone(), oninput: move |event| variant_id.set(event.value()) }
            if !variant_id.read().trim().is_empty() {
                label { r#for: "experiment-goal", "Goal ID" }
                input { id: "experiment-goal", required: true, value: goal_id.read().clone(), oninput: move |event| goal_id.set(event.value()) }
            }
            label { r#for: "experiment-name", "Experiment name" }
            input { id: "experiment-name", required: true, value: name.read().clone(), oninput: move |event| name.set(event.value()) }
            label { r#for: "experiment-description", "Description" }
            textarea { id: "experiment-description", placeholder: "Optional", value: description.read().clone(), oninput: move |event| description.set(event.value()) }
            label { r#for: "experiment-target-type", "Target type" }
            select {
                id: "experiment-target-type",
                onchange: move |event| target_type.set(event.value()),
                for (value, label) in TARGET_TYPES {
                    option {
                        key: "{value}",
                        value: "{value}",
                        selected: target_type.read().as_str() == value,
                        "{label}"
                    }
                }
            }
            label { r#for: "experiment-target-id", "Target ID" }
            input { id: "experiment-target-id", required: true, placeholder: "Pick an agent, workflow or scorer", value: target_id.read().clone(), oninput: move |event| target_id.set(event.value()) }
            label { r#for: "experiment-version", "Dataset version" }
            input { id: "experiment-version", r#type: "number", min: "1", value: version.read().clone(), oninput: move |event| version.set(event.value()) }
            label { r#for: "experiment-agent-version", "Agent version" }
            input { id: "experiment-agent-version", value: agent_version.read().clone(), oninput: move |event| agent_version.set(event.value()) }
            label { r#for: "experiment-scorers", "Scorer IDs" }
            input { id: "experiment-scorers", placeholder: "scorer-one, scorer-two", value: scorer_ids.read().clone(), oninput: move |event| scorer_ids.set(event.value()) }
            label { r#for: "experiment-request-context", "Request context (JSON)" }
            textarea { id: "experiment-request-context", aria_label: "Request context JSON", value: request_context.read().clone(), oninput: move |event| request_context.set(event.value()) }
            if let Some(message) = error.read().as_ref() {
                div { class: "screen-error", role: "alert",
                    p { "{message}" }
                    button { r#type: "submit", disabled: !can_submit, "Retry" }
                }
            }
            div { class: "form-actions",
                button { r#type: "button", disabled: *pending.read(), onclick: move |_| on_cancel.call(()), "Cancel" }
                button { r#type: "submit", disabled: !can_submit,
                    if *pending.read() { "Starting…" } else if initial.is_some() { "Rerun experiment" } else { "Run experiment" }
                }
            }
        }
    }
}
