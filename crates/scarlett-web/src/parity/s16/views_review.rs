use std::collections::{BTreeMap, BTreeSet};

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::ScreenContext;
use super::api;
use super::api_transport::{LoadError, encode};
use super::components::{EmptyState, status_class};
use super::models::{Experiment, ExperimentResult, ProposalPage, Score, TagProposal};
use super::url::build_query;

const REVIEW_STATUS: &str = "needs-review";
const COMPLETE_STATUS: &str = "complete";
const UNTAGGED: &str = "__untagged__";

#[derive(Clone, Debug)]
struct ReviewItem {
    result: ExperimentResult,
    dataset_id: String,
    scores: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Default)]
struct QueueData {
    experiments: Vec<Experiment>,
    items: Vec<ReviewItem>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Proposal {
    item_id: String,
    tags: Vec<String>,
    reason: Option<String>,
    accepted: bool,
}

fn review_path(context: &ScreenContext, query: String) -> String {
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    format!(
        "/factories/{}/experiments/review-queue{query}",
        encode(&context.project_id)
    )
}

fn experiment_path(project_id: &str, experiment_id: &str, item_id: Option<&str>) -> String {
    let suffix = item_id.map_or_else(String::new, |item| format!("/items/{}", encode(item)));
    format!(
        "/factories/{}/experiments/{}{}",
        encode(project_id),
        encode(experiment_id),
        suffix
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

fn scope_query(context: &ScreenContext, changes: &[(&str, Option<String>)]) -> String {
    let target_type = context.first("targetType").unwrap_or_default();
    let next_target_type = changes
        .iter()
        .find(|(key, _)| *key == "targetType")
        .and_then(|(_, value)| value.as_deref())
        .unwrap_or(target_type);
    let next_target_id = if next_target_type != target_type {
        ""
    } else {
        changes
            .iter()
            .find(|(key, _)| *key == "targetId")
            .and_then(|(_, value)| value.as_deref())
            .unwrap_or_else(|| context.first("targetId").unwrap_or_default())
    };
    let id_changed = next_target_type != target_type
        || next_target_id != context.first("targetId").unwrap_or_default();
    let mut all = changes.to_vec();
    all.push(("review", None));
    if id_changed {
        all.push(("experiment", None));
    }
    if next_target_type != target_type {
        all.push(("targetId", None));
    }
    changed_query(context, &all)
}

fn review_status(context: &ScreenContext) -> &'static str {
    match context.first("status") {
        Some("complete" | "completed") => COMPLETE_STATUS,
        _ => REVIEW_STATUS,
    }
}

fn status_label(status: &str) -> &'static str {
    if status == COMPLETE_STATUS {
        "Completed"
    } else {
        "Review queue"
    }
}

fn payload(value: &Value) -> String {
    match value {
        Value::Null => "—".to_owned(),
        Value::String(value) => value.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

fn result_tags(result: &ExperimentResult) -> Vec<String> {
    result.tags.clone().unwrap_or_default()
}

fn matches_tag(tags: &[String], tag: &str) -> bool {
    match tag {
        "" => true,
        UNTAGGED => tags.is_empty(),
        tag => tags.iter().any(|candidate| candidate == tag),
    }
}

fn tag_options(items: &[ReviewItem]) -> Vec<String> {
    let mut counts = BTreeMap::<String, usize>::new();
    for item in items {
        for tag in result_tags(&item.result) {
            *counts.entry(tag).or_default() += 1;
        }
    }
    let mut tags = counts.into_iter().collect::<Vec<_>>();
    tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    tags.into_iter().map(|(tag, _)| tag).collect()
}

fn scores_by_item(scores: Vec<Score>) -> BTreeMap<String, BTreeMap<String, f64>> {
    let mut grouped = BTreeMap::<String, BTreeMap<String, f64>>::new();
    for score in scores {
        let Some(item_id) = score.entity_id.or(score.dataset_item_id) else {
            continue;
        };
        let Some(value) = score.score else {
            continue;
        };
        grouped
            .entry(item_id)
            .or_default()
            .insert(score.scorer_id.unwrap_or_default(), value);
    }
    grouped
}

fn proposal_from_page(page: ProposalPage) -> Vec<Proposal> {
    page.proposed_tags
        .into_iter()
        .map(
            |TagProposal {
                 item_id,
                 tags,
                 reason,
             }| Proposal {
                item_id,
                tags,
                reason,
                accepted: true,
            },
        )
        .collect()
}

fn input_preview(value: &Value) -> String {
    let text = match value {
        Value::String(value) => value.clone(),
        value => value.to_string(),
    };
    text.chars().take(100).collect()
}

fn merge_tags(existing: &[String], proposed: &[String]) -> Vec<String> {
    let mut merged = existing.to_vec();
    for tag in proposed {
        if !merged.contains(tag) {
            merged.push(tag.clone());
        }
    }
    merged
}

fn visible_items(data: &QueueData, tag: &str) -> Vec<ReviewItem> {
    data.items
        .iter()
        .filter(|item| matches_tag(&result_tags(&item.result), tag))
        .cloned()
        .collect()
}

async fn load_queue(project_id: &str, context: &ScreenContext) -> Result<QueueData, LoadError> {
    let mut filters = Vec::new();
    if let Some(target_type) = context
        .first("targetType")
        .filter(|value| !value.is_empty())
    {
        filters.push(("targetType", target_type.to_owned()));
    }
    if let Some(target_id) = context.first("targetId").filter(|value| !value.is_empty()) {
        filters.push(("targetId", target_id.to_owned()));
    }
    let discovered = api::all_experiments(project_id, &filters).await?;
    let selected = context.first("experiment").unwrap_or_default();
    let experiments = if selected.is_empty() {
        discovered
    } else {
        discovered
            .into_iter()
            .filter(|experiment| experiment.id == selected)
            .collect()
    };
    let status = review_status(context);
    let mut items = Vec::new();
    for experiment in &experiments {
        let Some(dataset_id) = experiment.dataset_id.clone() else {
            continue;
        };
        let page =
            match api::experiment_results(project_id, &dataset_id, &experiment.id, 0, Some(status))
                .await
            {
                Ok(page) => page,
                Err(_) => continue,
            };
        let matching = page
            .results
            .into_iter()
            .filter(|result| result.status.as_deref() == Some(status))
            .collect::<Vec<_>>();
        if matching.is_empty() {
            continue;
        }
        let scores = api::run_scores(project_id, &experiment.id)
            .await
            .unwrap_or_default();
        let scores = scores_by_item(scores);
        for result in matching {
            let item_scores = scores.get(&result.item_id).cloned().unwrap_or_default();
            items.push(ReviewItem {
                result,
                dataset_id: dataset_id.clone(),
                scores: item_scores,
            });
        }
    }
    Ok(QueueData { experiments, items })
}

pub fn review_queue(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut selected = use_signal(BTreeSet::<String>::new);
    let mut mutation_error = use_signal(|| None::<(String, String)>);
    let mut mutation_pending = use_signal(BTreeSet::<String>::new);
    let mut show_analyze = use_signal(|| false);
    let mut analyze_model = use_signal(String::new);
    let mut analyze_prompt = use_signal(String::new);
    let mut analyze_error = use_signal(|| None::<String>);
    let mut analyze_pending = use_signal(|| false);
    let mut proposals = use_signal(Vec::<Proposal>::new);
    let mut show_proposals = use_signal(|| false);
    let mut proposal_error = use_signal(|| None::<String>);
    let mut proposal_pending = use_signal(|| false);
    let mut new_tag = use_signal(String::new);

    let status = review_status(&context);
    let tag = context.first("tag").unwrap_or_default().to_owned();
    let target_type = context.first("targetType").unwrap_or_default().to_owned();
    let target_id = context.first("targetId").unwrap_or_default().to_owned();
    let experiment_id = context.first("experiment").unwrap_or_default().to_owned();
    let featured = context.first("review").unwrap_or_default().to_owned();

    let resource_context = context.clone();
    let queue = use_resource(move || {
        let _ = refresh();
        let context = resource_context.clone();
        async move { load_queue(&context.project_id, &context).await }
    });

    let snapshot = queue.read().clone();
    let data = snapshot
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned();
    let items = data
        .as_ref()
        .map(|data| visible_items(data, &tag))
        .unwrap_or_default();
    let options = data
        .as_ref()
        .map(|data| tag_options(&data.items))
        .unwrap_or_default();
    let untagged_count = data
        .as_ref()
        .map(|data| {
            data.items
                .iter()
                .filter(|item| result_tags(&item.result).is_empty())
                .count()
        })
        .unwrap_or(0);
    let selected_items = items
        .iter()
        .filter(|item| selected().contains(&item.result.id))
        .cloned()
        .collect::<Vec<_>>();
    let all_selected = !items.is_empty()
        && items
            .iter()
            .all(|item| selected().contains(&item.result.id));
    let featured_item = items
        .iter()
        .find(|item| item.result.id == featured)
        .cloned();
    let featured_index = items.iter().position(|item| item.result.id == featured);
    let key_context = context.clone();
    let key_featured = featured.clone();
    let key_navigator = navigator.clone();

    rsx! {
        main {
            class: "review-queue-page",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    if show_proposals() {
                        show_proposals.set(false);
                    } else if show_analyze() {
                        show_analyze.set(false);
                    } else if !key_featured.is_empty() {
                        let query = changed_query(&key_context, &[("review", None)]);
                        key_navigator.replace(review_path(&key_context, query));
                    }
                }
            },
            nav { class: "parity-breadcrumbs", aria_label: "Breadcrumb",
                Link { to: format!("/factories/{}/experiments", encode(&context.project_id)), "Experiments" }
                span { " / " }
                span { "Review queue" }
            }
            h1 { class: "sr-only", "Review Queue" }
            section { class: "review-filters", aria_label: "Review queue filters",
                label { r#for: "review-experiment", "Experiment" }
                select {
                    id: "review-experiment",
                    aria_label: "Experiment",
                    value: "{experiment_id}",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            let query = scope_query(&context, &[("experiment", Some(value))]);
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "", "All experiments" }
                    for experiment in data.as_ref().map(|data| data.experiments.as_slice()).unwrap_or(&[]) {
                        option { key: "{experiment.id}", value: "{experiment.id}", "{experiment.display_name()}" }
                    }
                }
                label { r#for: "review-status", "Status" }
                select {
                    id: "review-status",
                    aria_label: "Status",
                    value: "{status_label(status)}",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = if event.value() == "Completed" { "complete" } else { "needs-review" };
                            let query = scope_query(&context, &[("status", Some(value.to_owned()))]);
                            selected.set(BTreeSet::new());
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "Review queue", "Review queue" }
                    option { value: "Completed", "Completed" }
                }
                label { r#for: "review-tag", "Tag" }
                select {
                    id: "review-tag",
                    aria_label: "Tag",
                    value: "{tag}",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            let query = changed_query(&context, &[("tag", Some(value)), ("review", None)]);
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "", "All tags" }
                    if untagged_count > 0 {
                        option { value: UNTAGGED, "Untagged" }
                    }
                    for option in &options {
                        option { key: "{option}", value: "{option}", "{option}" }
                    }
                }
                label { r#for: "review-target-type", "Target type" }
                select {
                    id: "review-target-type",
                    value: "{target_type}",
                    onchange: {
                        let context = context.clone();
                        let navigator = navigator.clone();
                        move |event| {
                            let value = event.value();
                            let query = scope_query(&context, &[("targetType", Some(value))]);
                            navigator.push(review_path(&context, query));
                        }
                    },
                    option { value: "", "All target types" }
                    option { value: "agent", "Agent" }
                    option { value: "agent-controller", "Agent controller" }
                    option { value: "workflow", "Workflow" }
                    option { value: "scorer", "Scorer" }
                }
                if !target_type.is_empty() {
                    label { r#for: "review-target-id", "Target" }
                    input {
                        id: "review-target-id",
                        value: "{target_id}",
                        onchange: {
                            let context = context.clone();
                            let navigator = navigator.clone();
                            move |event| {
                                let value = event.value();
                                let query = scope_query(&context, &[("targetId", Some(value))]);
                                navigator.push(review_path(&context, query));
                            }
                        }
                    }
                }
                if !experiment_id.is_empty() {
                    Link {
                        class: "review-see-experiment",
                        to: experiment_path(&context.project_id, &experiment_id, None),
                        "See experiment"
                    }
                }
            }
            match &snapshot {
                None => rsx! { p { class: "parity-loading", role: "status", "Loading review queue…" } },
                Some(Err(LoadError::Unauthorized)) => rsx! {
                    section { class: "parity-error", role: "alert",
                        h2 { "Session expired" }
                        p { "Your session has expired. Sign in again." }
                        button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                    }
                },
                Some(Err(LoadError::Forbidden)) => rsx! {
                    section { class: "parity-error", role: "alert",
                        h2 { "Permission denied" }
                        p { "You do not have permission to access experiments." }
                        button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                    }
                },
                Some(Err(error)) => rsx! {
                    section { class: "parity-error", role: "alert",
                        h2 { "Failed to load experiments" }
                        p { "{error}" }
                        button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                    }
                },
                Some(Ok(data)) => rsx! {
                    if let Some((message, _)) = mutation_error.read().as_ref() {
                        div { class: "parity-error", role: "alert",
                            p { "{message}" }
                            button { r#type: "button", onclick: move |_| mutation_error.set(None), "Dismiss" }
                            button { r#type: "button", onclick: { let mut refresh = refresh; move |_| refresh += 1 }, "Retry" }
                        }
                    }
                    if status == REVIEW_STATUS && !selected_items.is_empty() {
                        section { class: "review-selection", aria_label: "Selected items",
                            span { "{selected_items.len()} selected" }
                            label { r#for: "review-bulk-tag", "Tag" }
                            input {
                                id: "review-bulk-tag",
                                placeholder: "Add tag",
                                value: "{new_tag}",
                                oninput: move |event| new_tag.set(event.value())
                            }
                            button {
                                r#type: "button",
                                disabled: new_tag.read().trim().is_empty() || !mutation_pending.read().is_empty(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = selected_items.clone();
                                    move |_| {
                                        let tag = new_tag.read().trim().to_owned();
                                        if tag.is_empty() {
                                            return;
                                        }
                                        new_tag.set(String::new());
                                        for item in &items {
                                            let item = item.clone();
                                            let tags = merge_tags(&result_tags(&item.result), std::slice::from_ref(&tag));
                                            let project_id = project_id.clone();
                                            let result_id = item.result.id.clone();
                                            mutation_pending.write().insert(result_id.clone());
                                            mutation_error.set(None);
                                            spawn(async move {
                                                let outcome = api::update_result(&project_id, &item.dataset_id, &item.result.experiment_id, &result_id, &json!({"tags":tags})).await;
                                                mutation_pending.write().remove(&result_id);
                                                match outcome {
                                                    Ok(_) => refresh += 1,
                                                    Err(error) => mutation_error.set(Some((format!("Failed to update tags: {error}"), result_id))),
                                                }
                                            });
                                        }
                                    }
                                },
                                "Apply tag"
                            }
                            button {
                                r#type: "button",
                                disabled: !mutation_pending.read().is_empty(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = selected_items.clone();
                                    move |_| {
                                        for item in &items {
                                            let item = item.clone();
                                            let project_id = project_id.clone();
                                            let result_id = item.result.id.clone();
                                            mutation_pending.write().insert(result_id.clone());
                                            mutation_error.set(None);
                                            spawn(async move {
                                                let outcome = api::update_result(&project_id, &item.dataset_id, &item.result.experiment_id, &result_id, &json!({"status":"complete"})).await;
                                                mutation_pending.write().remove(&result_id);
                                                selected.write().remove(&result_id);
                                                match outcome {
                                                    Ok(_) => refresh += 1,
                                                    Err(error) => mutation_error.set(Some((format!("Failed to mark as reviewed: {error}"), result_id))),
                                                }
                                            });
                                        }
                                        selected.set(BTreeSet::new());
                                    }
                                },
                                "Mark as reviewed"
                            }
                            details { class: "review-more-actions",
                                summary { aria_label: "More actions", "More actions" }
                                button {
                                    r#type: "button",
                                    onclick: move |_| {
                                        analyze_error.set(None);
                                        show_analyze.set(true);
                                    },
                                    "Analyze"
                                }
                                button {
                                    r#type: "button",
                                    disabled: !mutation_pending.read().is_empty(),
                                    onclick: {
                                        let project_id = context.project_id.clone();
                                        let items = selected_items.clone();
                                        move |_| {
                                            for item in &items {
                                                let item = item.clone();
                                                let project_id = project_id.clone();
                                                let result_id = item.result.id.clone();
                                                mutation_pending.write().insert(result_id.clone());
                                                mutation_error.set(None);
                                                spawn(async move {
                                                    let outcome = api::update_result(&project_id, &item.dataset_id, &item.result.experiment_id, &result_id, &json!({"status":null})).await;
                                                    mutation_pending.write().remove(&result_id);
                                                    selected.write().remove(&result_id);
                                                    match outcome {
                                                        Ok(_) => refresh += 1,
                                                        Err(error) => mutation_error.set(Some((format!("Failed to remove from queue: {error}"), result_id))),
                                                    }
                                                });
                                            }
                                            selected.set(BTreeSet::new());
                                        }
                                    },
                                    "Remove from queue"
                                }
                            }
                        }
                    }
                    if show_analyze() {
                        div { class: "parity-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "analyze-title",
                            h2 { id: "analyze-title", "Analyze Items" }
                            p { "Use an LLM to automatically suggest tags for the selected items." }
                            label { r#for: "analyze-model", "Model" }
                            input {
                                id: "analyze-model",
                                placeholder: "provider/model",
                                value: "{analyze_model}",
                                oninput: move |event| analyze_model.set(event.value())
                            }
                            p { "{selected_items.len()} item{} will be analyzed", if selected_items.len() == 1 { "" } else { "s" } }
                            label { r#for: "analyze-prompt", "Instructions (optional)" }
                            textarea {
                                id: "analyze-prompt",
                                placeholder: "E.g., Focus on safety issues and factual errors",
                                rows: 3,
                                value: "{analyze_prompt}",
                                oninput: move |event| analyze_prompt.set(event.value())
                            }
                            if let Some(error) = analyze_error.read().as_ref() {
                                div { class: "parity-error", role: "alert",
                                    p { "Analysis failed: {error}" }
                                    button { r#type: "button", onclick: move |_| show_analyze.set(true), "Retry" }
                                }
                            }
                            button { r#type: "button", disabled: *analyze_pending.read(), onclick: move |_| show_analyze.set(false), "Cancel" }
                            button {
                                r#type: "button",
                                disabled: analyze_model.read().trim().is_empty() || *analyze_pending.read(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let targets = selected_items.clone();
                                    move |_| {
                                        let model_id = analyze_model.read().trim().to_owned();
                                        if model_id.is_empty() {
                                            return;
                                        }
                                        let prompt = analyze_prompt.read().trim().to_owned();
                                        let project_id = project_id.clone();
                                        let targets = targets.clone();
                                        analyze_pending.set(true);
                                        analyze_error.set(None);
                                        show_analyze.set(false);
                                        spawn(async move {
                                            let available_tags = tag_options(&targets);
                                            let body_items = targets.iter().map(|item| {
                                                let mut body = json!({
                                                    "id": item.result.id,
                                                    "input": item.result.input,
                                                    "scores": item.scores,
                                                });
                                                if !item.result.output.is_null() {
                                                    body["output"] = item.result.output.clone();
                                                }
                                                if !item.result.error.is_null() {
                                                    body["error"] = json!(payload(&item.result.error));
                                                }
                                                let tags = result_tags(&item.result);
                                                if !tags.is_empty() {
                                                    body["existingTags"] = json!(tags);
                                                }
                                                body
                                            }).collect::<Vec<_>>();
                                            let mut body = json!({"modelId":model_id,"items":body_items});
                                            if !available_tags.is_empty() {
                                                body["availableTags"] = json!(available_tags);
                                            }
                                            if !prompt.is_empty() {
                                                body["prompt"] = json!(prompt);
                                            }
                                            let outcome = api::propose_tags(&project_id, &body).await;
                                            analyze_pending.set(false);
                                            match outcome {
                                                Ok(page) => {
                                                    let next = proposal_from_page(page);
                                                    if !next.is_empty() {
                                                        proposals.set(next);
                                                        show_proposals.set(true);
                                                    }
                                                },
                                                Err(error) => analyze_error.set(Some(error.to_string())),
                                            }
                                        });
                                    }
                                },
                                if *analyze_pending.read() { "Analyzing…" } else { "Analyze" }
                            }
                        }
                    }
                    if show_proposals() {
                        div { class: "parity-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "proposals-title",
                            h2 { id: "proposals-title", "Review Proposed Tags" }
                            p {
                                "{} of {} proposals selected",
                                proposals.read().iter().filter(|proposal| proposal.accepted).count(),
                                proposals.read().len()
                            }
                            for (index, proposal) in proposals.read().iter().enumerate() {
                                div { key: "{proposal.item_id}", class: "review-proposal",
                                    input {
                                        r#type: "checkbox",
                                        aria_label: "Select proposal for {proposal.item_id}",
                                        checked: proposal.accepted,
                                        onchange: move |event| {
                                            proposals.write()[index].accepted = event.checked();
                                        }
                                    }
                                    p { class: "review-proposal-input",
                                        "{data.items.iter().find(|item| item.result.id == proposal.item_id).map(|item| input_preview(&item.result.input)).unwrap_or_else(|| proposal.item_id.clone())}"
                                    }
                                    ul {
                                        for (tag_index, tag) in proposal.tags.iter().enumerate() {
                                            li { key: "{tag}",
                                                input {
                                                    aria_label: "Rename tag {tag}",
                                                    value: "{tag}",
                                                    onchange: move |event| {
                                                        proposals.write()[index].tags[tag_index] = event.value();
                                                    },
                                                    onkeydown: move |event| {
                                                        if event.key() == Key::Escape {
                                                            show_proposals.set(false);
                                                        }
                                                    }
                                                }
                                                button {
                                                    r#type: "button",
                                                    aria_label: "Remove tag {tag}",
                                                    onclick: {
                                                        let proposal_item_id = proposal.item_id.clone();
                                                        let tag = tag.clone();
                                                        move |_| {
                                                            if let Some(proposal) = proposals.write().iter_mut().find(|proposal| proposal.item_id == proposal_item_id) {
                                                                proposal.tags.retain(|candidate| candidate != &tag);
                                                            }
                                                        }
                                                    },
                                                    "Remove"
                                                }
                                            }
                                        }
                                    }
                                    if let Some(reason) = &proposal.reason {
                                        p { "{reason}" }
                                    }
                                }
                            }
                            if let Some(error) = proposal_error.read().as_ref() {
                                div { class: "parity-error", role: "alert",
                                    p { "Failed to update tags: {error}" }
                                    button { r#type: "button", onclick: move |_| show_proposals.set(true), "Retry" }
                                }
                            }
                            button { r#type: "button", onclick: move |_| show_proposals.set(false), "Cancel" }
                            button {
                                r#type: "button",
                                disabled: proposals.read().iter().all(|proposal| !proposal.accepted) || *proposal_pending.read(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = data.items.clone();
                                    move |_| {
                                        let accepted = proposals.read().iter().filter(|proposal| proposal.accepted).cloned().collect::<Vec<_>>();
                                        let project_id = project_id.clone();
                                        let items = items.clone();
                                        proposal_pending.set(true);
                                        proposal_error.set(None);
                                        spawn(async move {
                                            let mut failed = None;
                                            for proposal in accepted {
                                                let Some(item) = items.iter().find(|item| item.result.id == proposal.item_id) else {
                                                    continue;
                                                };
                                                let tags = merge_tags(&result_tags(&item.result), &proposal.tags);
                                                let outcome = api::update_result(&project_id, &item.dataset_id, &item.result.experiment_id, &item.result.id, &json!({"tags":tags})).await;
                                                if let Err(error) = outcome {
                                                    failed = Some(error.to_string());
                                                }
                                            }
                                            proposal_pending.set(false);
                                            match failed {
                                                Some(error) => proposal_error.set(Some(error)),
                                                None => {
                                                    show_proposals.set(false);
                                                    refresh += 1;
                                                }
                                            }
                                        });
                                    }
                                },
                                "Accept {} proposals", proposals.read().iter().filter(|proposal| proposal.accepted).count()
                            }
                        }
                    }
                    if items.is_empty() {
                        if status == COMPLETE_STATUS {
                            EmptyState { message: "No completed reviews yet. Items marked as complete will appear here for auditing.".to_owned() }
                        } else {
                            EmptyState { message: "No items to review. When experiment results are flagged for review, they will appear here.".to_owned() }
                        }
                    } else {
                        table { class: "parity-table review-list",
                            thead { tr {
                                if status == REVIEW_STATUS {
                                    th {
                                        input {
                                            r#type: "checkbox",
                                            aria_label: "Select all",
                                            checked: all_selected,
                                            onchange: {
                                                let ids = items.iter().map(|item| item.result.id.clone()).collect::<Vec<_>>();
                                                move |_| {
                                                    if all_selected {
                                                        selected.set(BTreeSet::new());
                                                    } else {
                                                        selected.set(ids.iter().cloned().collect());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                th { "Item ID" }
                                th { "Input" }
                                th { "Tags" }
                                th { "Scores" }
                            } }
                            tbody {
                                for item in &items {
                                    tr {
                                        key: "{item.result.id}",
                                        tabindex: 0,
                                        aria_label: "Review item {item.result.id}",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = item.result.id.clone();
                                            let featured = featured.clone();
                                            move |_| {
                                                let value = if featured == id { String::new() } else { id.clone() };
                                                let query = changed_query(&context, &[("review", Some(value))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        onkeydown: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = item.result.id.clone();
                                            let featured = featured.clone();
                                            move |event| {
                                                if event.key() == Key::Enter {
                                                    let value = if featured == id { String::new() } else { id.clone() };
                                                    let query = changed_query(&context, &[("review", Some(value))]);
                                                    navigator.push(review_path(&context, query));
                                                }
                                            }
                                        },
                                        if status == REVIEW_STATUS {
                                            td {
                                                input {
                                                    r#type: "checkbox",
                                                    aria_label: "Select {item.result.id}",
                                                    checked: selected().contains(&item.result.id),
                                                    onclick: move |event| event.stop_propagation(),
                                                    onchange: {
                                                        let id = item.result.id.clone();
                                                        move |_| {
                                                            if selected().contains(&id) {
                                                                selected.write().remove(&id);
                                                            } else {
                                                                selected.write().insert(id.clone());
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        td { "{item.result.item_id}" }
                                        td { "{input_preview(&item.result.input)}" }
                                        td { "{result_tags(&item.result).join(\", \")}" }
                                        td {
                                            for (scorer, value) in &item.scores {
                                                span { key: "{scorer}", class: "review-score", "{scorer}: {value}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(item) = featured_item {
                        aside { class: "review-detail", aria_label: "Review item {item.result.id}",
                            header {
                                h2 { "Review item {item.result.id}" }
                                if featured_index.is_some_and(|index| index > 0) {
                                    button {
                                        r#type: "button",
                                        aria_label: "Previous item",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = items[featured_index.unwrap() - 1].result.id.clone();
                                            move |_| {
                                                let query = changed_query(&context, &[("review", Some(id.clone()))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        "Previous"
                                    }
                                }
                                if featured_index.is_some_and(|index| index + 1 < items.len()) {
                                    button {
                                        r#type: "button",
                                        aria_label: "Next item",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = items[featured_index.unwrap() + 1].result.id.clone();
                                            move |_| {
                                                let query = changed_query(&context, &[("review", Some(id.clone()))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        "Next"
                                    }
                                }
                                button {
                                    r#type: "button",
                                    aria_label: "Close",
                                    onclick: {
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        move |_| {
                                            let query = changed_query(&context, &[("review", None)]);
                                            navigator.push(review_path(&context, query));
                                        }
                                    },
                                    "Close"
                                }
                            }
                            Link {
                                to: experiment_path(&context.project_id, &item.result.experiment_id, Some(&item.result.item_id)),
                                "See experiment"
                            }
                            if !item.result.trace_id.as_deref().unwrap_or_default().is_empty() {
                                span { "See trace" }
                            }
                            dl {
                                div { dt { "Item Id" } dd { "{item.result.item_id}" } }
                                div { dt { "Created" } dd { "{item.result.created_at}" } }
                                div { dt { "Status" } dd { span { class: status_class(item.result.status.as_deref().unwrap_or_default()), "{item.result.status.as_deref().unwrap_or_default()}" } } }
                                div {
                                    dt { "Tags" }
                                    dd {
                                        for tag in result_tags(&item.result) {
                                            span { key: "{tag}",
                                                "{tag}"
                                                if status == REVIEW_STATUS {
                                                    button {
                                                        r#type: "button",
                                                        aria_label: "Remove tag {tag}",
                                                        onclick: {
                                                            let item = item.to_owned();
                                                            let project_id = context.project_id.clone();
                                                            let tag = tag.clone();
                                                            move |_| {
                                                                let tags = result_tags(&item.result).into_iter().filter(|candidate| *candidate != tag).collect::<Vec<_>>();
                                                                let result_id = item.result.id.clone();
                                                                mutation_pending.write().insert(result_id.clone());
                                                                mutation_error.set(None);
                                                                spawn(async move {
                                                                    let outcome = api::update_result(&project_id, &item.dataset_id, &item.result.experiment_id, &result_id, &json!({"tags":tags})).await;
                                                                    mutation_pending.write().remove(&result_id);
                                                                    match outcome {
                                                                        Ok(_) => refresh += 1,
                                                                        Err(error) => mutation_error.set(Some((format!("Failed to update tags: {error}"), result_id))),
                                                                    }
                                                                });
                                                            }
                                                        },
                                                        "Remove"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            section { h3 { "Input" }, pre { "{payload(&item.result.input)}" } }
                            section { h3 { "Output" }, pre { "{payload(&item.result.output)}" } }
                            if !item.result.error.is_null() {
                                section { h3 { "Error" }, pre { "{payload(&item.result.error)}" } }
                            }
                            section { h3 { "Ground truth" }, pre { "{payload(&item.result.ground_truth.clone().unwrap_or(Value::Null))}" } }
                            section {
                                h3 { "Scores" }
                                for (scorer, value) in &item.scores {
                                    p { key: "{scorer}", "{scorer}: {value}" }
                                }
                            }
                            if status == REVIEW_STATUS {
                                button {
                                    r#type: "button",
                                    disabled: mutation_pending.read().contains(&item.result.id),
                                    onclick: {
                                        let item = item.to_owned();
                                        let project_id = context.project_id.clone();
                                        let context = context.clone();
                                        let navigator = navigator.clone();
                                        move |_| {
                                            let result_id = item.result.id.clone();
                                            mutation_pending.write().insert(result_id.clone());
                                            mutation_error.set(None);
                                            let item = item.clone();
                                            let project_id = project_id.clone();
                                            let context = context.clone();
                                            spawn(async move {
                                                let outcome = api::update_result(&project_id, &item.dataset_id, &item.result.experiment_id, &result_id, &json!({"status":"complete"})).await;
                                                mutation_pending.write().remove(&result_id);
                                                selected.write().remove(&result_id);
                                                match outcome {
                                                    Ok(_) => {
                                                        let query = changed_query(&context, &[("review", None)]);
                                                        navigator.push(review_path(&context, query));
                                                        refresh += 1;
                                                    },
                                                    Err(error) => mutation_error.set(Some((format!("Failed to mark as reviewed: {error}"), result_id))),
                                                }
                                            });
                                        }
                                    },
                                    "Mark as reviewed"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parity::s16::models::{ExperimentResult, Score, TagProposal};

    fn result(id: &str, status: &str, tags: &[&str]) -> ExperimentResult {
        ExperimentResult {
            id: id.to_owned(),
            item_id: format!("item-{id}"),
            experiment_id: "run-a".to_owned(),
            status: Some(status.to_owned()),
            tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
            ..ExperimentResult::default()
        }
    }

    fn item(id: &str, status: &str, tags: &[&str]) -> ReviewItem {
        ReviewItem {
            result: result(id, status, tags),
            dataset_id: "alpha".to_owned(),
            scores: BTreeMap::new(),
        }
    }

    #[test]
    fn tag_filter_supports_all_untagged_and_named_tags() {
        let tagged = item("r1", REVIEW_STATUS, &["hallucitation"]);
        let untagged = item("r2", REVIEW_STATUS, &[]);
        let tags = result_tags(&tagged.result);
        assert!(matches_tag(&tags, ""));
        assert!(matches_tag(&tags, "hallucitation"));
        assert!(!matches_tag(&tags, UNTAGGED));
        assert!(!matches_tag(&tags, "other"));
        assert!(matches_tag(&result_tags(&untagged.result), UNTAGGED));
        assert!(!matches_tag(
            &result_tags(&untagged.result),
            "hallucitation"
        ));
    }

    #[test]
    fn tag_options_are_most_used_first_with_alphabetical_ties() {
        let items = vec![
            item("r1", REVIEW_STATUS, &["beta", "alpha"]),
            item("r2", REVIEW_STATUS, &["beta"]),
            item("r3", REVIEW_STATUS, &["alpha"]),
        ];
        assert_eq!(tag_options(&items), ["beta", "alpha"]);
    }

    #[test]
    fn completed_status_is_only_complete() {
        let mut context = ScreenContext::default();
        assert_eq!(review_status(&context), REVIEW_STATUS);
        context
            .query
            .insert("status".to_owned(), vec!["complete".to_owned()]);
        assert_eq!(review_status(&context), COMPLETE_STATUS);
        context
            .query
            .insert("status".to_owned(), vec!["needs-review".to_owned()]);
        assert_eq!(review_status(&context), REVIEW_STATUS);
    }

    #[test]
    fn narrowing_the_scope_drops_experiment_and_review() {
        let mut context = ScreenContext::default();
        context
            .query
            .insert("targetType".to_owned(), vec!["agent".to_owned()]);
        context
            .query
            .insert("targetId".to_owned(), vec!["a1".to_owned()]);
        context
            .query
            .insert("experiment".to_owned(), vec!["run-a".to_owned()]);
        context
            .query
            .insert("review".to_owned(), vec!["r1".to_owned()]);
        let query = scope_query(&context, &[("targetType", Some("workflow".to_owned()))]);
        let pairs = super::super::url::query_pairs(&query);
        assert_eq!(pairs["targetType"], ["workflow"]);
        assert!(!pairs.contains_key("targetId"));
        assert!(!pairs.contains_key("experiment"));
        assert!(!pairs.contains_key("review"));
    }

    #[test]
    fn changing_only_the_review_param_keeps_the_scope() {
        let mut context = ScreenContext::default();
        context
            .query
            .insert("experiment".to_owned(), vec!["run-a".to_owned()]);
        let query = scope_query(&context, &[("status", Some("complete".to_owned()))]);
        let pairs = super::super::url::query_pairs(&query);
        assert_eq!(pairs["experiment"], ["run-a"]);
        assert_eq!(pairs["status"], ["complete"]);
        assert!(!pairs.contains_key("review"));
    }

    #[test]
    fn scores_group_by_item_and_scorer() {
        let scores = vec![
            Score {
                entity_id: Some("i1".to_owned()),
                scorer_id: Some("accuracy".to_owned()),
                score: Some(0.5),
                ..Score::default()
            },
            Score {
                entity_id: Some("i1".to_owned()),
                scorer_id: Some("accuracy".to_owned()),
                score: Some(0.75),
                ..Score::default()
            },
            Score {
                entity_id: Some("i2".to_owned()),
                scorer_id: Some("safety".to_owned()),
                score: None,
                ..Score::default()
            },
            Score {
                entity_id: None,
                dataset_item_id: Some("i3".to_owned()),
                scorer_id: Some("safety".to_owned()),
                score: Some(1.0),
                ..Score::default()
            },
        ];
        let grouped = scores_by_item(scores);
        assert_eq!(grouped["i1"]["accuracy"], 0.75);
        assert!(!grouped.contains_key("i2"));
        assert_eq!(grouped["i3"]["safety"], 1.0);
    }

    #[test]
    fn proposals_start_accepted_and_merge_without_duplicates() {
        let page = ProposalPage {
            proposed_tags: vec![TagProposal {
                item_id: "r1".to_owned(),
                tags: vec!["a".to_owned(), "b".to_owned()],
                reason: Some("because".to_owned()),
            }],
        };
        let proposals = proposal_from_page(page);
        assert_eq!(proposals.len(), 1);
        assert!(proposals[0].accepted);
        assert_eq!(
            merge_tags(&["a".to_owned()], &proposals[0].tags),
            ["a", "b"]
        );
    }

    #[test]
    fn input_preview_is_capped_at_one_hundred_chars() {
        let long = Value::String("x".repeat(150));
        assert_eq!(input_preview(&long).chars().count(), 100);
        assert_eq!(input_preview(&json!({"a":1})), "{\"a\":1}");
    }

    #[test]
    fn visible_items_apply_the_tag_filter() {
        let data = QueueData {
            experiments: vec![],
            items: vec![
                item("r1", REVIEW_STATUS, &["hallucitation"]),
                item("r2", REVIEW_STATUS, &[]),
            ],
        };
        assert_eq!(visible_items(&data, "").len(), 2);
        assert_eq!(visible_items(&data, UNTAGGED).len(), 1);
        assert_eq!(visible_items(&data, "hallucitation")[0].result.id, "r1");
        assert!(visible_items(&data, "missing").is_empty());
    }
}
