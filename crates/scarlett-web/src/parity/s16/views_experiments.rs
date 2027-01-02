use std::collections::{BTreeMap, BTreeSet};

use dioxus::prelude::*;
use serde_json::{Map, Value, json};

use super::ScreenContext;
use super::api;
use super::api_transport::{LoadError, encode, patch, post};
use super::components::{EmptyState, LoadErrorView, status_class};
use super::models::{
    Comparison, Dataset, Experiment, ExperimentPage, ExperimentResult, ExperimentSummary,
    ResultPage, ReviewSummary, Score,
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
    results: BTreeMap<String, Vec<ExperimentResult>>,
    scores: BTreeMap<String, Vec<Score>>,
}

#[derive(Clone, Debug)]
struct ResultsData {
    results: ResultPage,
    scores: Vec<Score>,
    scores_error: Option<LoadError>,
}

#[derive(Clone, Debug, PartialEq)]
struct ExperimentDraft {
    name: String,
    description: String,
    target_type: String,
    target_id: String,
    version: Option<i64>,
    request_context: Option<Value>,
    agent_version: String,
    scorer_ids: Vec<String>,
}

impl ExperimentDraft {
    fn body(&self) -> Value {
        let mut body = Map::new();
        body.insert("name".to_owned(), json!(self.name));
        if !self.description.is_empty() {
            body.insert("description".to_owned(), json!(self.description));
        }
        body.insert("targetType".to_owned(), json!(self.target_type));
        body.insert("targetId".to_owned(), json!(self.target_id));
        body.insert("start".to_owned(), json!(true));
        if let Some(version) = self.version {
            body.insert("version".to_owned(), json!(version));
        }
        if let Some(request_context) = &self.request_context {
            body.insert("requestContext".to_owned(), request_context.clone());
        }
        if !self.agent_version.is_empty() {
            body.insert("agentVersion".to_owned(), json!(self.agent_version));
        }
        if !self.scorer_ids.is_empty() {
            body.insert("scorerIds".to_owned(), json!(self.scorer_ids));
        }
        Value::Object(body)
    }
}

fn experiment_patch(
    name: &str,
    original_name: Option<&str>,
    description: &str,
    original_description: Option<&str>,
) -> Value {
    let mut body = Map::new();
    if name != original_name.unwrap_or_default() {
        body.insert("name".to_owned(), json!(name));
    }
    let description = (!description.is_empty()).then_some(description);
    if description != original_description {
        body.insert(
            "description".to_owned(),
            description.map_or(Value::Null, |value| json!(value)),
        );
    }
    Value::Object(body)
}

fn result_patch(result: &ExperimentResult, status: &str, tags: &[String], comment: &str) -> Value {
    let mut body = Map::new();
    let status = (!status.is_empty()).then_some(status);
    if status != result.status.as_deref() {
        body.insert(
            "status".to_owned(),
            status.map_or(Value::Null, |status| json!(status)),
        );
    }
    let tags = (!tags.is_empty()).then_some(tags);
    if tags != result.tags.as_deref() {
        body.insert(
            "tags".to_owned(),
            tags.map_or_else(|| json!([]), |tags| json!(tags)),
        );
    }
    let comment = (!comment.is_empty()).then_some(comment);
    if comment != result.comment.as_deref() {
        body.insert(
            "comment".to_owned(),
            comment.map_or(Value::Null, |comment| json!(comment)),
        );
    }
    Value::Object(body)
}

fn experiment_request_key(context: &ScreenContext) -> String {
    format!(
        "{}:{}:{}:{}",
        context.project_id,
        context.dataset_id.as_deref().unwrap_or_default(),
        context.experiment_id.as_deref().unwrap_or_default(),
        build_query(&context.query)
    )
}

fn result_item_path(context: &ScreenContext, experiment: &str, item: &str) -> String {
    experiments_path(
        &context.project_id,
        &format!("/{}/items/{}", encode(experiment), encode(item)),
        build_query(&context.query),
    )
}

fn average_score(scores: &[Score]) -> Option<f64> {
    let values = scores
        .iter()
        .filter_map(|score| score.score)
        .collect::<Vec<_>>();
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

fn metric_visible(hidden: &BTreeSet<String>, metric: &str) -> bool {
    !hidden.contains(metric)
}

fn toggle_metric(hidden: &mut BTreeSet<String>, metric: &str, visible: bool) {
    if visible {
        hidden.remove(metric);
    } else {
        hidden.insert(metric.to_owned());
    }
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

#[path = "views_experiments/experiment_compare.rs"]
pub(crate) mod experiment_compare;
#[path = "views_experiments/experiment_create.rs"]
pub(crate) mod experiment_create;
#[path = "views_experiments/experiment_detail.rs"]
pub(crate) mod experiment_detail;
#[path = "views_experiments/experiment_list.rs"]
pub(crate) mod experiment_list;

pub use experiment_compare::compare_experiments;
pub(super) use experiment_create::NewExperimentForm;
pub use experiment_detail::experiment_detail;
pub use experiment_list::experiments_list;

#[cfg(test)]
mod tests {
    include!("views_experiments/tests.rs");
}
