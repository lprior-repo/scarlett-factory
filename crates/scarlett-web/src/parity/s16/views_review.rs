use std::collections::{BTreeMap, BTreeSet};

use dioxus::prelude::*;
use serde_json::{Map, Value, json};

use super::ScreenContext;
use super::api;
use super::api_transport::{LoadError, encode, get};
use super::components::{EmptyState, status_class};
use super::models::{
    Experiment, ExperimentResult, Pagination, ProposalPage, Score, ScorePage, TagProposal,
};
use super::url::build_query;

const REVIEW_STATUS: &str = "needs-review";
const COMPLETE_STATUS: &str = "complete";
const UNTAGGED: &str = "__untagged__";
const MAX_LIST_PAGES: i64 = 100;
const MAX_REVIEW_ITEMS: usize = 10_000;

#[derive(Clone, Debug, Default, PartialEq)]
struct ResultPatch {
    status: Option<String>,
    tags: Option<Vec<String>>,
    clear_status: bool,
}

impl ResultPatch {
    fn status(status: &str) -> Self {
        Self {
            status: Some(status.to_owned()),
            tags: None,
            clear_status: false,
        }
    }

    fn clear_status() -> Self {
        Self {
            status: None,
            tags: None,
            clear_status: true,
        }
    }

    fn tags(tags: Vec<String>) -> Self {
        Self {
            status: None,
            tags: Some(tags),
            clear_status: false,
        }
    }

    fn json(&self) -> Value {
        let mut body = Map::new();
        if self.clear_status {
            body.insert("status".to_owned(), Value::Null);
        } else if let Some(status) = &self.status {
            body.insert("status".to_owned(), Value::String(status.clone()));
        }
        if let Some(tags) = &self.tags {
            body.insert(
                "tags".to_owned(),
                Value::Array(tags.iter().cloned().map(Value::String).collect()),
            );
        }
        Value::Object(body)
    }
}

#[derive(Clone, Debug)]
struct MutationRequest {
    item: ReviewItem,
    patch: ResultPatch,
    operation: &'static str,
    close_detail: bool,
}

#[derive(Clone, Debug)]
struct MutationFailure {
    message: String,
    requests: Vec<MutationRequest>,
}

#[derive(Clone, Debug)]
struct AnalyzeRequest {
    model_id: String,
    prompt: String,
    items: Vec<ReviewItem>,
    available_tags: Vec<String>,
}

#[derive(Clone, Debug)]
struct AnalyzeFailure {
    message: String,
    request: AnalyzeRequest,
}

#[derive(Clone, Debug)]
struct ProposalFailure {
    message: String,
    requests: Vec<MutationRequest>,
}

#[derive(Clone, Debug, Default)]
struct MutationOutcome {
    succeeded: Vec<MutationRequest>,
    failure: Option<MutationFailure>,
}

#[derive(Debug)]
struct TraversalBudget {
    remaining: i64,
}

impl Default for TraversalBudget {
    fn default() -> Self {
        Self {
            remaining: MAX_LIST_PAGES,
        }
    }
}

impl TraversalBudget {
    fn take(&mut self, resource: &str) -> Result<(), LoadError> {
        if self.remaining == 0 {
            return Err(LoadError::Failed(format!(
                "Review loading exceeded {MAX_LIST_PAGES} paged requests while loading {resource}; refine the filters"
            )));
        }
        self.remaining -= 1;
        Ok(())
    }
}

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

fn next_page(pagination: &Pagination, page: i64) -> Result<Option<i64>, LoadError> {
    if !pagination.has_more {
        return Ok(None);
    }
    if page < 0 || page >= MAX_LIST_PAGES - 1 {
        return Err(LoadError::Failed(format!(
            "Review loading exceeded {MAX_LIST_PAGES} pages; refine the filters"
        )));
    }
    Ok(Some(page + 1))
}

async fn load_experiments(
    project_id: &str,
    filters: &[(&str, String)],
    budget: &mut TraversalBudget,
) -> Result<Vec<Experiment>, LoadError> {
    let mut experiments = Vec::new();
    let mut page_number = 0;
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(page_number) {
            return Err(LoadError::Failed(
                "Review experiment pagination repeated a page".to_owned(),
            ));
        }
        budget.take("experiments")?;
        let page = api::list_experiments(project_id, page_number, None, filters).await?;
        let next = next_page(&page.pagination, page_number)?;
        experiments.extend(page.experiments);
        match next {
            Some(next) => page_number = next,
            None => return Ok(experiments),
        }
    }
}

async fn load_scores(
    project_id: &str,
    experiment_id: &str,
    budget: &mut TraversalBudget,
) -> Result<Vec<Score>, LoadError> {
    let mut scores = Vec::new();
    let mut page_number = 0;
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(page_number) {
            return Err(LoadError::Failed(
                "Review score pagination repeated a page".to_owned(),
            ));
        }
        budget.take("scores")?;
        let page: ScorePage = get(
            project_id,
            &format!(
                "/api/scores/run/{}?page={page_number}&perPage=100",
                encode(experiment_id)
            ),
        )
        .await?;
        let next = next_page(&page.pagination, page_number)?;
        scores.extend(page.scores);
        match next {
            Some(next) => page_number = next,
            None => return Ok(scores),
        }
    }
}

async fn load_queue(project_id: &str, context: &ScreenContext) -> Result<QueueData, LoadError> {
    let mut filters = Vec::new();
    if let Some(target_type) = context.first("targetType").filter(|value| {
        matches!(
            *value,
            "agent" | "agent-controller" | "workflow" | "scorer" | "processor"
        )
    }) {
        filters.push(("targetType", target_type.to_owned()));
        if let Some(target_id) = context.first("targetId").filter(|value| !value.is_empty()) {
            filters.push(("targetId", target_id.to_owned()));
        }
    }
    let mut budget = TraversalBudget::default();
    let discovered = load_experiments(project_id, &filters, &mut budget).await?;
    let selected = context.first("experiment").unwrap_or_default();
    let scoped = discovered
        .iter()
        .filter(|experiment| selected.is_empty() || experiment.id == selected)
        .collect::<Vec<_>>();
    let status = review_status(context);
    let tag = context.first("tag").unwrap_or_default();
    let wanted = context.first("review").filter(|value| !value.is_empty());
    let mut items = Vec::new();
    let mut visited = BTreeSet::new();
    for experiment in scoped {
        let Some(dataset_id) = experiment.dataset_id.clone() else {
            continue;
        };
        let mut scores = None;
        let mut page_number = 0;
        loop {
            let key = format!("{}:{page_number}", experiment.id);
            if !visited.insert(key) {
                return Err(LoadError::Failed(format!(
                    "Review result pagination repeated a page for experiment {}",
                    experiment.id
                )));
            }
            budget.take("results")?;
            let page = api::experiment_results(
                project_id,
                &dataset_id,
                &experiment.id,
                page_number,
                Some(status),
            )
            .await?;
            let next = next_page(&page.pagination, page_number)?;
            let matching = page
                .results
                .into_iter()
                .filter(|result| result.status.as_deref() == Some(status))
                .collect::<Vec<_>>();
            if !matching.is_empty() && scores.is_none() {
                scores = Some(scores_by_item(
                    load_scores(project_id, &experiment.id, &mut budget).await?,
                ));
            }
            for result in matching {
                let item_scores = scores
                    .as_ref()
                    .and_then(|scores| scores.get(&result.item_id))
                    .cloned()
                    .unwrap_or_default();
                items.push(ReviewItem {
                    result,
                    dataset_id: dataset_id.clone(),
                    scores: item_scores,
                });
                if items.len() > MAX_REVIEW_ITEMS {
                    return Err(LoadError::Failed(format!(
                        "Review queue exceeded {MAX_REVIEW_ITEMS} items; refine the filters"
                    )));
                }
            }
            match next {
                Some(next) => page_number = next,
                None => break,
            }
        }
    }
    if wanted.is_some_and(|wanted| {
        !items
            .iter()
            .any(|item| item.result.id == wanted && matches_tag(&result_tags(&item.result), tag))
    }) {
        return Err(LoadError::Failed(
            "The deep-linked review item was not found with the current status and tag filters"
                .to_owned(),
        ));
    }
    Ok(QueueData {
        experiments: discovered,
        items,
    })
}

async fn apply_mutations(project_id: &str, requests: Vec<MutationRequest>) -> MutationOutcome {
    let mut outcome = MutationOutcome::default();
    let mut failed = Vec::new();
    let mut first_error = None;
    for request in requests {
        let result = api::update_result(
            project_id,
            &request.item.dataset_id,
            &request.item.result.experiment_id,
            &request.item.result.id,
            &request.patch.json(),
        )
        .await;
        match result {
            Ok(_) => outcome.succeeded.push(request),
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(format!("Failed to {}: {error}", request.operation));
                }
                failed.push(request);
            }
        }
    }
    if !failed.is_empty() {
        let mut message = first_error.unwrap_or_else(|| "Failed to update review items".to_owned());
        if failed.len() > 1 {
            message.push_str(&format!(" ({} requests failed)", failed.len()));
        }
        outcome.failure = Some(MutationFailure {
            message,
            requests: failed,
        });
    }
    outcome
}

fn analyze_body(request: &AnalyzeRequest) -> Value {
    let items = request
        .items
        .iter()
        .map(|item| {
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
        })
        .collect::<Vec<_>>();
    let mut body = json!({"modelId": request.model_id, "items": items});
    if !request.available_tags.is_empty() {
        body["availableTags"] = json!(request.available_tags);
    }
    if !request.prompt.is_empty() {
        body["prompt"] = json!(request.prompt);
    }
    body
}

fn analysis_item_count_label(count: usize) -> String {
    format!(
        "{count} item{} will be analyzed",
        if count == 1 { "" } else { "s" }
    )
}

fn tag_request(
    item: &ReviewItem,
    tags: Vec<String>,
    operation: &'static str,
) -> Option<MutationRequest> {
    (tags != result_tags(&item.result)).then(|| MutationRequest {
        item: item.clone(),
        patch: ResultPatch::tags(tags),
        operation,
        close_detail: false,
    })
}

fn proposal_requests(proposals: &[Proposal], items: &[ReviewItem]) -> Vec<MutationRequest> {
    proposals
        .iter()
        .filter(|proposal| proposal.accepted)
        .filter_map(|proposal| {
            let item = items
                .iter()
                .find(|item| item.result.id == proposal.item_id)?;
            let tags = merge_tags(&result_tags(&item.result), &proposal.tags);
            tag_request(item, tags, "update tags")
        })
        .collect()
}

fn run_mutations(
    project_id: String,
    requests: Vec<MutationRequest>,
    mut pending: Signal<BTreeSet<String>>,
    mut failure: Signal<Option<MutationFailure>>,
    mut refresh: Signal<u64>,
    mut selected: Signal<BTreeSet<String>>,
    mut close_detail: Signal<bool>,
) {
    if requests.is_empty() {
        return;
    }
    failure.set(None);
    for request in &requests {
        pending.write().insert(request.item.result.id.clone());
    }
    spawn(async move {
        let outcome = apply_mutations(&project_id, requests).await;
        for request in &outcome.succeeded {
            pending.write().remove(&request.item.result.id);
            if request.patch.status.is_some() || request.patch.clear_status {
                selected.write().remove(&request.item.result.id);
            }
            if request.close_detail {
                close_detail.set(true);
            }
        }
        if !outcome.succeeded.is_empty() {
            refresh += 1;
        }
        if let Some(failed) = outcome.failure {
            for request in &failed.requests {
                pending.write().remove(&request.item.result.id);
            }
            failure.set(Some(failed));
        }
    });
}

fn run_analysis(
    project_id: String,
    request: AnalyzeRequest,
    mut pending: Signal<bool>,
    mut failure: Signal<Option<AnalyzeFailure>>,
    mut show_analyze: Signal<bool>,
    mut proposals: Signal<Vec<Proposal>>,
    mut show_proposals: Signal<bool>,
) {
    pending.set(true);
    failure.set(None);
    show_analyze.set(true);
    show_proposals.set(false);
    spawn(async move {
        let body = analyze_body(&request);
        let outcome = api::propose_tags(&project_id, &body).await;
        pending.set(false);
        match outcome {
            Ok(page) => {
                let next = proposal_from_page(page);
                if next.is_empty() {
                    failure.set(Some(AnalyzeFailure {
                        message: "Analysis returned no tag proposals".to_owned(),
                        request,
                    }));
                    show_analyze.set(true);
                } else {
                    proposals.set(next);
                    show_analyze.set(false);
                    show_proposals.set(true);
                }
            }
            Err(error) => {
                failure.set(Some(AnalyzeFailure {
                    message: error.to_string(),
                    request,
                }));
                show_analyze.set(true);
            }
        }
    });
}

fn run_proposal_mutations(
    project_id: String,
    requests: Vec<MutationRequest>,
    mut pending: Signal<bool>,
    mut failure: Signal<Option<ProposalFailure>>,
    mut show_proposals: Signal<bool>,
    mut refresh: Signal<u64>,
) {
    if requests.is_empty() {
        failure.set(None);
        show_proposals.set(false);
        return;
    }
    pending.set(true);
    failure.set(None);
    show_proposals.set(true);
    spawn(async move {
        let outcome = apply_mutations(&project_id, requests).await;
        pending.set(false);
        if !outcome.succeeded.is_empty() {
            refresh += 1;
        }
        if let Some(failed) = outcome.failure {
            failure.set(Some(ProposalFailure {
                message: failed.message,
                requests: failed.requests,
            }));
            show_proposals.set(true);
        } else {
            show_proposals.set(false);
        }
    });
}

fn review_resource_key(context: &ScreenContext) -> String {
    format!("{}:{}", context.project_id, build_query(&context.query))
}

pub fn review_queue(context: ScreenContext) -> Element {
    let key = review_resource_key(&context);
    rsx! { ReviewQueue { key: "{key}", context } }
}

#[component]
fn ReviewQueue(context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let mut refresh = use_signal(|| 0_u64);
    let mut selected = use_signal(BTreeSet::<String>::new);
    let mut mutation_error = use_signal(|| None::<MutationFailure>);
    let mut mutation_pending = use_signal(BTreeSet::<String>::new);
    let mut show_analyze = use_signal(|| false);
    let mut analyze_model = use_signal(String::new);
    let mut analyze_prompt = use_signal(String::new);
    let mut analyze_error = use_signal(|| None::<AnalyzeFailure>);
    let mut analyze_pending = use_signal(|| false);
    let mut proposals = use_signal(Vec::<Proposal>::new);
    let mut show_proposals = use_signal(|| false);
    let mut proposal_error = use_signal(|| None::<ProposalFailure>);
    let mut proposal_pending = use_signal(|| false);
    let mut new_tag = use_signal(String::new);
    let mut detail_tag = use_signal(String::new);
    let mut close_detail = use_signal(|| false);
    let effect_context = context.clone();
    let effect_navigator = navigator.clone();
    use_effect(move || {
        if close_detail() {
            close_detail.set(false);
            let query = changed_query(&effect_context, &[("review", None)]);
            effect_navigator.replace(review_path(&effect_context, query));
        }
    });

    let status = review_status(&context);
    let tag = context.first("tag").unwrap_or_default().to_owned();
    let target_type = context.first("targetType").unwrap_or_default().to_owned();
    let target_id = context.first("targetId").unwrap_or_default().to_owned();
    let experiment_id = context.first("experiment").unwrap_or_default().to_owned();
    let featured = context.first("review").unwrap_or_default().to_owned();

    let resource_context = context.clone();
    let queue = use_resource(move || {
        let _ = refresh();
        let resource_context = resource_context.clone();
        async move { load_queue(&resource_context.project_id, &resource_context).await }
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
    let accepted_count = proposals
        .read()
        .iter()
        .filter(|proposal| proposal.accepted)
        .count();
    let proposal_count = proposals.read().len();
    let proposal_selection_label =
        format!("{accepted_count} of {proposal_count} proposals selected");
    let accept_proposals_label = format!("Accept {accepted_count} proposals");

    rsx! {
        main {
            class: "review-queue-page",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    if show_proposals() {
                        if !proposal_pending() {
                            show_proposals.set(false);
                        }
                    } else if show_analyze() {
                        if !analyze_pending() {
                            show_analyze.set(false);
                        }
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
                    if let Some(failure) = mutation_error.read().as_ref() {
                        div { class: "parity-error", role: "alert",
                            p { "{failure.message}" }
                            button { r#type: "button", onclick: move |_| mutation_error.set(None), "Dismiss" }
                            button {
                                r#type: "button",
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let requests = failure.requests.clone();
                                    move |_| run_mutations(project_id.clone(), requests.clone(), mutation_pending, mutation_error, refresh, selected, close_detail)
                                },
                                "Retry"
                            }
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
                                        let requests = items.iter().filter_map(|item| {
                                            let tags = merge_tags(&result_tags(&item.result), std::slice::from_ref(&tag));
                                            tag_request(item, tags, "update tags")
                                        }).collect::<Vec<_>>();
                                        if !requests.is_empty() {
                                            new_tag.set(String::new());
                                        }
                                        run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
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
                                        let requests = items.iter().map(|item| MutationRequest {
                                            item: item.clone(),
                                            patch: ResultPatch::status(COMPLETE_STATUS),
                                            operation: "mark as reviewed",
                                            close_detail: false,
                                        }).collect::<Vec<_>>();
                                        run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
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
                                            let requests = items.iter().map(|item| MutationRequest {
                                                item: item.clone(),
                                                patch: ResultPatch::clear_status(),
                                                operation: "remove from queue",
                                                close_detail: false,
                                            }).collect::<Vec<_>>();
                                            run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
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
                            p { "{analysis_item_count_label(selected_items.len())}" }
                            label { r#for: "analyze-prompt", "Instructions (optional)" }
                            textarea {
                                id: "analyze-prompt",
                                placeholder: "E.g., Focus on safety issues and factual errors",
                                rows: 3,
                                value: "{analyze_prompt}",
                                oninput: move |event| analyze_prompt.set(event.value())
                            }
                            if let Some(failure) = analyze_error.read().as_ref() {
                                div { class: "parity-error", role: "alert",
                                    p { "Analysis failed: {failure.message}" }
                                    button {
                                        r#type: "button",
                                        disabled: *analyze_pending.read(),
                                        onclick: {
                                            let project_id = context.project_id.clone();
                                            let request = failure.request.clone();
                                            move |_| run_analysis(project_id.clone(), request.clone(), analyze_pending, analyze_error, show_analyze, proposals, show_proposals)
                                        },
                                        "Retry"
                                    }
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
                                        if model_id.is_empty() || targets.is_empty() {
                                            return;
                                        }
                                        let request = AnalyzeRequest {
                                            model_id,
                                            prompt: analyze_prompt.read().trim().to_owned(),
                                            available_tags: tag_options(&targets),
                                            items: targets.clone(),
                                        };
                                        run_analysis(project_id.clone(), request, analyze_pending, analyze_error, show_analyze, proposals, show_proposals);
                                    }
                                },
                                if *analyze_pending.read() { "Analyzing…" } else { "Analyze" }
                            }
                        }
                    }
                    if show_proposals() {
                        div { class: "parity-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "proposals-title",
                            h2 { id: "proposals-title", "Review Proposed Tags" }
                            p { "{proposal_selection_label}"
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
                                                        if event.key() == Key::Escape && !proposal_pending() {
                                                            show_proposals.set(false);
                                                        }
                                                    },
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
                            if let Some(failure) = proposal_error.read().as_ref() {
                                div { class: "parity-error", role: "alert",
                                    p { "{failure.message}" }
                                    button {
                                        r#type: "button",
                                        disabled: *proposal_pending.read(),
                                        onclick: {
                                            let project_id = context.project_id.clone();
                                            let requests = failure.requests.clone();
                                            move |_| run_proposal_mutations(project_id.clone(), requests.clone(), proposal_pending, proposal_error, show_proposals, refresh)
                                        },
                                        "Retry"
                                    }
                                }
                            }
                            button {
                                r#type: "button",
                                disabled: *proposal_pending.read(),
                                onclick: move |_| show_proposals.set(false),
                                "Cancel"
                            }
                            button {
                                r#type: "button",
                                disabled: proposals.read().iter().all(|proposal| !proposal.accepted) || *proposal_pending.read(),
                                onclick: {
                                    let project_id = context.project_id.clone();
                                    let items = data.items.clone();
                                    move |_| {
                                        let requests = proposal_requests(&proposals.read(), &items);
                                        run_proposal_mutations(project_id.clone(), requests, proposal_pending, proposal_error, show_proposals, refresh);
                                    }
                                },
                                "{accept_proposals_label}"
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
                                if let Some(index) = featured_index.filter(|index| *index > 0) {
                                    button {
                                        r#type: "button",
                                        aria_label: "Previous item",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = items[index - 1].result.id.clone();
                                            move |_| {
                                                let query = changed_query(&context, &[("review", Some(id.clone()))]);
                                                navigator.push(review_path(&context, query));
                                            }
                                        },
                                        "Previous"
                                    }
                                }
                                if let Some(index) = featured_index.filter(|index| index + 1 < items.len()) {
                                    button {
                                        r#type: "button",
                                        aria_label: "Next item",
                                        onclick: {
                                            let context = context.clone();
                                            let navigator = navigator.clone();
                                            let id = items[index + 1].result.id.clone();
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
                            if let Some(trace_id) = item.result.trace_id.as_deref().filter(|id| !id.is_empty()) {
                                button {
                                    r#type: "button",
                                    aria_label: "See trace",
                                    title: "See trace",
                                    onclick: {
                                        let trace_id = trace_id.to_owned();
                                        move |_| {
                                            if let Some(window) = web_sys::window() {
                                                let _ = window.open_with_url(&format!("/traces?traceId={}", encode(&trace_id)));
                                            }
                                        }
                                    },
                                    "See trace"
                                }
                            }
                            button {
                                r#type: "button",
                                aria_label: "Copy item ID to clipboard",
                                title: "Copy item ID to clipboard",
                                onclick: {
                                    let item_id = item.result.item_id.clone();
                                    move |_| {
                                        if let Some(window) = web_sys::window() {
                                            let clipboard = window.navigator().clipboard();
                                            let _ = clipboard.write_text(&item_id);
                                        }
                                    }
                                },
                                "Copy item ID"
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
                                                        disabled: mutation_pending.read().contains(&item.result.id),
                                                        onclick: {
                                                            let item = item.clone();
                                                            let project_id = context.project_id.clone();
                                                            let tag = tag.clone();
                                                            move |_| {
                                                                let tags = result_tags(&item.result).into_iter().filter(|candidate| *candidate != tag).collect::<Vec<_>>();
                                                                let requests = tag_request(&item, tags, "update tags").into_iter().collect::<Vec<_>>();
                                                                run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                                            }
                                                        },
                                                        "Remove"
                                                    }
                                                }
                                            }
                                        }
                                        if status == REVIEW_STATUS {
                                            input {
                                                aria_label: "Add tag to {item.result.id}",
                                                placeholder: "Add tag",
                                                value: "{detail_tag}",
                                                oninput: move |event| detail_tag.set(event.value())
                                            }
                                            button {
                                                r#type: "button",
                                                disabled: detail_tag.read().trim().is_empty() || mutation_pending.read().contains(&item.result.id),
                                                onclick: {
                                                    let item = item.clone();
                                                    let project_id = context.project_id.clone();
                                                    move |_| {
                                                        let tag = detail_tag.read().trim().to_owned();
                                                        let tags = merge_tags(&result_tags(&item.result), std::slice::from_ref(&tag));
                                                        let requests = tag_request(&item, tags, "update tags").into_iter().collect::<Vec<_>>();
                                                        if !requests.is_empty() {
                                                            detail_tag.set(String::new());
                                                        }
                                                        run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
                                                    }
                                                },
                                                "Add tag"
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
                                        let item = item.clone();
                                        let project_id = context.project_id.clone();
                                        move |_| {
                                            let requests = vec![MutationRequest {
                                                item: item.clone(),
                                                patch: ResultPatch::status(COMPLETE_STATUS),
                                                operation: "mark as reviewed",
                                                close_detail: true,
                                            }];
                                            run_mutations(project_id.clone(), requests, mutation_pending, mutation_error, refresh, selected, close_detail);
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
    fn analysis_item_count_uses_singular_and_plural() {
        assert_eq!(analysis_item_count_label(1), "1 item will be analyzed");
        assert_eq!(analysis_item_count_label(0), "0 items will be analyzed");
        assert_eq!(analysis_item_count_label(3), "3 items will be analyzed");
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
    fn pagination_continues_after_an_empty_page_and_stops_without_more() {
        let mut pagination = Pagination {
            has_more: true,
            ..Pagination::default()
        };
        assert_eq!(next_page(&pagination, 0).unwrap(), Some(1));
        assert_eq!(next_page(&pagination, 1).unwrap(), Some(2));
        pagination.has_more = false;
        assert_eq!(next_page(&pagination, 2).unwrap(), None);
        assert!(
            next_page(
                &Pagination {
                    has_more: true,
                    ..Pagination::default()
                },
                -1
            )
            .is_err()
        );
    }

    #[test]
    fn traversal_budget_rejects_unbounded_loading() {
        let mut budget = TraversalBudget { remaining: 1 };
        assert!(budget.take("results").is_ok());
        assert!(budget.take("scores").is_err());
    }

    #[test]
    fn result_patches_omit_unchanged_fields_and_empty_tag_lists_are_retained() {
        assert_eq!(
            ResultPatch::status(COMPLETE_STATUS).json(),
            json!({"status":"complete"})
        );
        assert_eq!(ResultPatch::tags(Vec::new()).json(), json!({"tags":[]}));
        assert_eq!(ResultPatch::default().json(), json!({}));
    }

    #[test]
    fn clear_status_patch_sends_explicit_null() {
        assert_eq!(ResultPatch::clear_status().json(), json!({"status":null}));
    }

    #[test]
    fn analyze_request_omits_absent_optional_fields() {
        let mut reviewed = item("r1", REVIEW_STATUS, &["existing"]);
        reviewed.result.input = json!("question");
        reviewed.result.output = Value::Null;
        reviewed.result.error = Value::Null;
        let without_optional = AnalyzeRequest {
            model_id: "provider/model".to_owned(),
            prompt: String::new(),
            items: vec![reviewed.clone()],
            available_tags: Vec::new(),
        };
        let body = analyze_body(&without_optional);
        assert_eq!(body["modelId"], "provider/model");
        assert_eq!(body["items"][0]["existingTags"], json!(["existing"]));
        assert!(body["items"][0].get("output").is_none());
        assert!(body["items"][0].get("error").is_none());
        assert!(body.get("prompt").is_none());
        assert!(body.get("availableTags").is_none());
        reviewed.result.output = json!("answer");
        let with_optional = AnalyzeRequest {
            prompt: "focus".to_owned(),
            available_tags: vec!["safety".to_owned()],
            items: vec![reviewed],
            ..without_optional
        };
        let body = analyze_body(&with_optional);
        assert_eq!(body["items"][0]["output"], "answer");
        assert_eq!(body["prompt"], "focus");
        assert_eq!(body["availableTags"], json!(["safety"]));
    }

    #[test]
    fn proposal_requests_include_only_accepted_changes() {
        let items = vec![item("r1", REVIEW_STATUS, &["existing"])];
        let proposals = vec![
            Proposal {
                item_id: "r1".to_owned(),
                tags: vec!["existing".to_owned()],
                reason: None,
                accepted: true,
            },
            Proposal {
                item_id: "r1".to_owned(),
                tags: vec!["new".to_owned()],
                reason: None,
                accepted: false,
            },
        ];
        assert!(proposal_requests(&proposals, &items).is_empty());
        let proposals = vec![Proposal {
            item_id: "r1".to_owned(),
            tags: vec!["new".to_owned()],
            reason: None,
            accepted: true,
        }];
        let requests = proposal_requests(&proposals, &items);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].patch.json(), json!({"tags":["existing","new"]}));
    }

    #[test]
    fn query_navigation_changes_the_resource_key() {
        let mut context = ScreenContext {
            project_id: "project".to_owned(),
            ..ScreenContext::default()
        };
        context
            .query
            .insert("status".to_owned(), vec!["needs-review".to_owned()]);
        let initial = review_resource_key(&context);
        context
            .query
            .insert("review".to_owned(), vec!["r1".to_owned()]);
        assert_ne!(review_resource_key(&context), initial);
        let detail = review_resource_key(&context);
        context
            .query
            .insert("status".to_owned(), vec!["complete".to_owned()]);
        assert_ne!(review_resource_key(&context), detail);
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
