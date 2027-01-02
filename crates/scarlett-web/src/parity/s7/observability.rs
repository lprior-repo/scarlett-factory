use dioxus::prelude::*;
use serde_json::Value;

use super::client::{RequestError, get};
use super::common::{Empty, ReadFailure, go};
use super::mastra_model::{Pagination, Trace, TracePage};
use crate::{routes::Route, workflow_runs::workflow_project};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObservabilityFilters {
    pub entity_type: Option<String>,
    pub entity_id: Option<String>,
    pub span_name: Option<String>,
    pub search: String,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub environment: Option<String>,
    pub page: u64,
}

impl ObservabilityFilters {
    pub fn path(&self, per_page: u64) -> String {
        let mut query = vec![format!("page={}", self.page), format!("perPage={per_page}")];
        for (key, value) in [
            ("entityType", &self.entity_type),
            ("entityId", &self.entity_id),
            ("spanName", &self.span_name),
            ("dateFrom", &self.date_from),
            ("dateTo", &self.date_to),
            ("environment", &self.environment),
        ] {
            if let Some(value) = value {
                query.push(format!("{key}={}", super::client::encode(value)));
            }
        }
        if !self.search.trim().is_empty() {
            query.push(format!(
                "search={}",
                super::client::encode(self.search.trim())
            ));
        }
        format!("/api/observability/traces?{}", query.join("&"))
    }
}

pub async fn list_traces(
    filters: &ObservabilityFilters,
    project: &str,
) -> Result<TracePage, RequestError> {
    get(&filters.path(50), project).await
}

#[derive(Clone, Debug, Default, PartialEq)]
struct FilterState {
    search: String,
    entity_type: String,
    entity_id: String,
    span_name: String,
    date_from: String,
    date_to: String,
    environment: String,
    page: u64,
}

impl FilterState {
    fn query(&self) -> ObservabilityFilters {
        ObservabilityFilters {
            search: self.search.clone(),
            entity_type: (!self.entity_type.is_empty()).then(|| self.entity_type.clone()),
            entity_id: (!self.entity_id.is_empty()).then(|| self.entity_id.clone()),
            span_name: (!self.span_name.is_empty()).then(|| self.span_name.clone()),
            date_from: (!self.date_from.is_empty()).then(|| self.date_from.clone()),
            date_to: (!self.date_to.is_empty()).then(|| self.date_to.clone()),
            environment: (!self.environment.is_empty()).then(|| self.environment.clone()),
            page: self.page,
        }
    }

    fn submitted(&self) -> Self {
        Self {
            page: 0,
            ..self.clone()
        }
    }

    fn at_page(&self, page: u64) -> Self {
        Self {
            page,
            ..self.clone()
        }
    }
}

#[component]
pub fn ObservabilityTraces() -> Element {
    let mut filters = use_signal(FilterState::default);
    let mut applied = use_signal(FilterState::default);
    rsx! {
        main { class: "s7-observability",
            h1 { "Observability" }
            p { "Traces across every instrumented Mastra entity." }
            form { class: "s7-trace-filters", onsubmit: move |event| { event.prevent_default(); applied.set(filters.peek().submitted()); },
                label { r#for: "s7-trace-search", "Search" }
                input { id: "s7-trace-search", r#type: "search", value: "{filters.read().search}", oninput: move |event| filters.write().search = event.value() }
                label { r#for: "s7-entity-type", "Entity type" }
                input { id: "s7-entity-type", value: "{filters.read().entity_type}", placeholder: "workflow_run", oninput: move |event| filters.write().entity_type = event.value() }
                label { r#for: "s7-entity-id", "Entity ID" }
                input { id: "s7-entity-id", value: "{filters.read().entity_id}", oninput: move |event| filters.write().entity_id = event.value() }
                label { r#for: "s7-span-name", "Span name" }
                input { id: "s7-span-name", value: "{filters.read().span_name}", oninput: move |event| filters.write().span_name = event.value() }
                label { r#for: "s7-date-from", "From" }
                input { id: "s7-date-from", r#type: "datetime-local", value: "{filters.read().date_from}", oninput: move |event| filters.write().date_from = event.value() }
                label { r#for: "s7-date-to", "To" }
                input { id: "s7-date-to", r#type: "datetime-local", value: "{filters.read().date_to}", oninput: move |event| filters.write().date_to = event.value() }
                label { r#for: "s7-environment", "Environment" }
                input { id: "s7-environment", value: "{filters.read().environment}", oninput: move |event| filters.write().environment = event.value() }
                button { r#type: "submit", "Filter" }
            }
            TraceResults { filters: applied.read().clone(), on_page: EventHandler::new(move |page| {
                applied.set(applied.peek().at_page(page));
                go(&format!("/observability/traces?page={page}"));
            }) }
        }
    }
}

#[component]
fn TraceResults(filters: FilterState, on_page: EventHandler<u64>) -> Element {
    let project = workflow_project().0;
    let mut traces = use_resource(move || {
        let query = filters.query();
        let project = project.clone();
        async move { list_traces(&query, &project).await }
    });
    rsx! {
        section { class: "s7-trace-results",
            match &*traces.read() {
                None => rsx! { p { role: "status", "Loading traces" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| traces.restart() } },
                Some(Ok(page)) => rsx! {
                    if page.spans.is_empty() {
                        Empty { title: "No traces found", description: "No traces match these filters." }
                    } else {
                        div { class: "s7-table-scroll",
                            table {
                                thead { tr { th { "Name" } th { "Trace" } th { "Entity" } th { "Started" } th { "Status" } } }
                                tbody {
                                    for trace in &page.spans {
                                        TraceRow { key: "{trace.trace_id}", trace: trace.clone() }
                                    }
                                }
                            }
                        }
                        TracePagination { page: page.pagination.clone().unwrap_or_default(), on_page }
                    }
                },
            }
        }
    }
}

#[component]
fn TraceRow(trace: Trace) -> Element {
    let entity_type = trace.entity_type.clone().unwrap_or_default();
    let entity_id = trace.entity_id.clone().unwrap_or_default();
    rsx! {
        tr {
            td { "{trace.name.clone().unwrap_or_default()}" }
            td { Link { to: Route::ObservabilityTrace { trace_id: trace.trace_id.clone() }, "{trace.trace_id}" } }
            td {
                if !entity_id.is_empty() {
                    a { href: entity_href(&entity_type, &entity_id), "{entity_id}" }
                }
            }
            td { "{trace.started_at.clone().unwrap_or_default()}" }
            td { if trace.error.is_some() { "Error" } else if trace.ended_at.is_some() { "Success" } else { "Running" } }
        }
    }
}

fn entity_href(entity_type: &str, entity_id: &str) -> String {
    match entity_type {
        "workflow_run" => Route::MastraWorkflowDefinition {
            id: entity_id.to_owned(),
            tab: Some("graph".into()),
            run_id: Some(entity_id.to_owned()),
        }
        .to_string(),
        "agent" => format!("/agents/{}", super::client::encode(entity_id)),
        "tool" => format!("/tools/{}", super::client::encode(entity_id)),
        _ => format!(
            "/observability/traces?entityId={}",
            super::client::encode(entity_id)
        ),
    }
}

#[component]
fn TracePagination(page: Pagination, on_page: EventHandler<u64>) -> Element {
    let page_label = format!(
        "Page {} of {}",
        page.page + 1,
        page.total.div_ceil(page.per_page.max(1))
    );
    let previous = page.page.saturating_sub(1);
    let next = page.page + 1;
    rsx! {
        nav { class: "s7-pagination", aria_label: "Trace pages",
            if page.page > 0 {
                button { r#type: "button", onclick: move |_| on_page.call(previous), "Previous" }
            }
            span { "{page_label}" }
            if page.has_more {
                button { r#type: "button", onclick: move |_| on_page.call(next), "Next" }
            }
        }
    }
}

#[component]
pub fn ObservabilityTrace(trace_id: String) -> Element {
    let project = workflow_project().0;
    let resource_id = trace_id.clone();
    let mut trace = use_resource(move || {
        let id = resource_id.clone();
        let project = project.clone();
        async move {
            get::<Value>(
                &format!("/api/observability/traces/{}", super::client::encode(&id)),
                &project,
            )
            .await
        }
    });
    let heading = format!("Trace {trace_id}");
    rsx! {
        main { class: "s7-trace-detail",
            nav { aria_label: "Breadcrumb", Link { to: Route::ObservabilityTraces {}, "Traces" } }
            h1 { "{heading}" }
            match &*trace.read() {
                None => rsx! { p { role: "status", "Loading trace" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| trace.restart() } },
                Some(Ok(trace)) => {
                    let id = trace_id.clone();
                    let span_count = trace.get("spans").and_then(Value::as_array).map_or(0, Vec::len);
                    let trace_text = format!("{trace:#}");
                    rsx! {
                        dl {
                            div { dt { "Trace ID" } dd { class: "s7-mono", "{id}" } }
                            div { dt { "Span count" } dd { "{span_count}" } }
                        }
                        pre { class: "s7-json", "{trace_text}" }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mastra_model::traces_path;
    use super::*;

    #[test]
    fn filters_encode_values_and_retain_paging() {
        let filters = ObservabilityFilters {
            entity_type: Some("workflow_run".to_owned()),
            entity_id: Some("a/b c".to_owned()),
            search: " failed ".to_owned(),
            page: 2,
            ..Default::default()
        };
        assert_eq!(
            filters.path(25),
            "/api/observability/traces?page=2&perPage=25&entityType=workflow_run&entityId=a%2Fb%20c&search=failed"
        );
        assert_eq!(
            traces_path("w", 0),
            "/api/observability/traces?entityType=workflow_run&entityId=w&page=0&perPage=20"
        );
    }

    #[test]
    fn selecting_a_page_changes_the_next_request_and_submit_resets_it() {
        let filters = FilterState {
            entity_type: "workflow_run".to_owned(),
            entity_id: "wf".to_owned(),
            page: 3,
            ..Default::default()
        };
        assert!(
            filters
                .query()
                .path(50)
                .starts_with("/api/observability/traces?page=3&")
        );
        let next = filters.at_page(4);
        assert_eq!(next.page, 4);
        assert!(
            next.query()
                .path(50)
                .starts_with("/api/observability/traces?page=4&")
        );
        assert_eq!(filters.page, 3);
        let resubmitted = next.submitted();
        assert_eq!(resubmitted.page, 0);
        assert_eq!(resubmitted.entity_id, "wf");
        assert!(
            resubmitted
                .query()
                .path(50)
                .starts_with("/api/observability/traces?page=0&")
        );
    }

    #[test]
    fn empty_filter_fields_stay_out_of_the_query() {
        let query = FilterState::default().query();
        assert_eq!(query, ObservabilityFilters::default());
        assert_eq!(
            query.path(50),
            "/api/observability/traces?page=0&perPage=50"
        );
    }
}
