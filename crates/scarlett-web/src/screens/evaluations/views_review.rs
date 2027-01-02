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
use crate::screens::workflows::observability::trace_route;

pub(crate) fn trace_href(project_id: &str, trace_id: &str) -> String {
    trace_route(project_id, trace_id).to_string()
}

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

#[path = "views_review/trace.rs"]
mod trace;

#[path = "views_review/queue.rs"]
mod queue;

pub use queue::review_queue;

#[cfg(test)]
mod tests {
    include!("views_review/tests.rs");
}
