use std::fmt;

use dioxus::prelude::*;
use serde_json::{Map, Value};

use super::client::{RequestError, encode, get};
use super::common::{Empty, ReadFailure, go};
use super::agent_api_model::{Pagination, Trace, TracePage};
use crate::{
    routes::Route,
    workflow_runs::{WorkflowSegment, workflow_project},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObservabilityFilters {
    pub entity_type: Option<String>,
    pub entity_id: Option<String>,
    pub span_name: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub environment: Option<String>,
    pub page: u64,
}

fn route_value(value: &str) -> String {
    encode(&encode(value))
}

fn decode_route_value(value: &str) -> Option<String> {
    percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .ok()
        .map(|value| value.into_owned())
}

fn present(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

impl ObservabilityFilters {
    fn fields(&self) -> [(&'static str, &Option<String>); 6] {
        [
            ("entityType", &self.entity_type),
            ("entityId", &self.entity_id),
            ("spanName", &self.span_name),
            ("dateFrom", &self.date_from),
            ("dateTo", &self.date_to),
            ("environment", &self.environment),
        ]
    }

    pub fn path(&self, per_page: u64) -> String {
        let mut query = vec![format!("page={}", self.page), format!("perPage={per_page}")];
        for (key, value) in [
            ("entityType", &self.entity_type),
            ("entityId", &self.entity_id),
            ("name", &self.span_name),
            ("environment", &self.environment),
        ] {
            if let Some(value) = value {
                query.push(format!("{key}={}", encode(value)));
            }
        }
        if let Some(range) = self.range() {
            query.push(format!("startedAt={}", encode(&range)));
        }
        format!("/api/observability/traces?{}", query.join("&"))
    }

    fn range(&self) -> Option<String> {
        let mut range = Map::new();
        if let Some(start) = self.date_from.as_deref().map(normalize_date) {
            range.insert("start".to_owned(), Value::String(start));
        }
        if let Some(end) = self.date_to.as_deref().map(normalize_date) {
            range.insert("end".to_owned(), Value::String(end));
            range.insert("endExclusive".to_owned(), Value::Bool(true));
        }
        (!range.is_empty()).then(|| Value::Object(range).to_string())
    }
}

impl From<&str> for ObservabilityFilters {
    fn from(query: &str) -> Self {
        let mut filters = Self::default();
        for part in query.split('&') {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            let Some(value) = decode_route_value(value) else {
                continue;
            };
            match key {
                "entityType" => filters.entity_type = present(value),
                "entityId" => filters.entity_id = present(value),
                "spanName" => filters.span_name = present(value),
                "dateFrom" => filters.date_from = present(value),
                "dateTo" => filters.date_to = present(value),
                "environment" => filters.environment = present(value),
                "page" => filters.page = value.parse().unwrap_or_default(),
                _ => {}
            }
        }
        filters
    }
}

impl fmt::Display for ObservabilityFilters {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        for (key, value) in self.fields() {
            if let Some(value) = value {
                parts.push(format!("{key}={}", route_value(value)));
            }
        }
        parts.push(format!("page={}", self.page));
        formatter.write_str(&parts.join("&"))
    }
}

pub async fn list_traces(
    filters: &ObservabilityFilters,
    project: &str,
) -> Result<TracePage, RequestError> {
    get(&filters.path(50), project).await
}

fn traces_route(project: &str, filters: ObservabilityFilters) -> Route {
    Route::ObservabilityTraces { filters }.in_project(project)
}

pub(crate) fn trace_route(project: &str, trace_id: &str) -> Route {
    trace_route_with_filters(project, trace_id, ObservabilityFilters::default())
}

fn trace_route_with_filters(project: &str, trace_id: &str, filters: ObservabilityFilters) -> Route {
    Route::ObservabilityTrace {
        trace_id: WorkflowSegment(trace_id.to_owned()),
        filters,
    }
    .in_project(project)
}

fn normalize_date(value: &str) -> String {
    if value.ends_with('Z') || value.contains('+') {
        return value.to_owned();
    }
    match value.len() {
        16 => format!("{value}:00Z"),
        19 => format!("{value}Z"),
        _ => value.to_owned(),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct FilterState {
    entity_type: String,
    entity_id: String,
    span_name: String,
    date_from: String,
    date_to: String,
    environment: String,
    page: u64,
}

impl From<&ObservabilityFilters> for FilterState {
    fn from(filters: &ObservabilityFilters) -> Self {
        Self {
            entity_type: filters.entity_type.clone().unwrap_or_default(),
            entity_id: filters.entity_id.clone().unwrap_or_default(),
            span_name: filters.span_name.clone().unwrap_or_default(),
            date_from: filters.date_from.clone().unwrap_or_default(),
            date_to: filters.date_to.clone().unwrap_or_default(),
            environment: filters.environment.clone().unwrap_or_default(),
            page: filters.page,
        }
    }
}

impl FilterState {
    fn query(&self) -> ObservabilityFilters {
        ObservabilityFilters {
            entity_type: present(self.entity_type.clone()),
            entity_id: present(self.entity_id.clone()),
            span_name: present(self.span_name.clone()),
            date_from: present(self.date_from.clone()),
            date_to: present(self.date_to.clone()),
            environment: present(self.environment.clone()),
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
pub fn ObservabilityTraces(filters: ObservabilityFilters) -> Element {
    rsx! {
        for filters in [filters] {
            ObservabilityTracesContent { key: "{filters}", filters }
        }
    }
}

#[component]
fn ObservabilityTracesContent(filters: ObservabilityFilters) -> Element {
    let project = workflow_project().0;
    let initial = FilterState::from(&filters);
    let mut draft = use_signal(move || initial);
    let applied = filters.clone();
    let submit_project = project.clone();
    let page_project = project.clone();
    let page_filters = filters.clone();
    rsx! {
        main { class: "workflows-observability",
            h1 { "Observability" }
            p { "Traces across every instrumented entity." }
            form { class: "workflows-trace-filters", onsubmit: move |event| {
                event.prevent_default();
                let next = draft.peek().submitted().query();
                go(&traces_route(&submit_project, next).to_string());
            },
                label { r#for: "workflows-entity-type", "Entity type" }
                input { id: "workflows-entity-type", value: "{draft.read().entity_type}", placeholder: "workflow_run", oninput: move |event| draft.write().entity_type = event.value() }
                label { r#for: "workflows-entity-id", "Entity ID" }
                input { id: "workflows-entity-id", value: "{draft.read().entity_id}", oninput: move |event| draft.write().entity_id = event.value() }
                label { r#for: "workflows-span-name", "Span name" }
                input { id: "workflows-span-name", value: "{draft.read().span_name}", oninput: move |event| draft.write().span_name = event.value() }
                label { r#for: "workflows-date-from", "From" }
                input { id: "workflows-date-from", r#type: "datetime-local", value: "{draft.read().date_from}", oninput: move |event| draft.write().date_from = event.value() }
                label { r#for: "workflows-date-to", "To" }
                input { id: "workflows-date-to", r#type: "datetime-local", value: "{draft.read().date_to}", oninput: move |event| draft.write().date_to = event.value() }
                label { r#for: "workflows-environment", "Environment" }
                input { id: "workflows-environment", value: "{draft.read().environment}", oninput: move |event| draft.write().environment = event.value() }
                button { r#type: "submit", "Filter" }
            }
            TraceResults { filters: applied, on_page: EventHandler::new(move |page| {
                let next = FilterState::from(&page_filters).at_page(page).query();
                go(&traces_route(&page_project, next).to_string());
            }) }
        }
    }
}

#[component]
pub(crate) fn TraceResults(filters: ObservabilityFilters, on_page: EventHandler<u64>) -> Element {
    let project = workflow_project().0;
    let resource_filters = filters.clone();
    let resource_project = project.clone();
    let mut traces = use_resource(move || {
        let query = resource_filters.clone();
        let project = resource_project.clone();
        async move { list_traces(&query, &project).await }
    });
    rsx! {
        section { class: "workflows-trace-results",
            match &*traces.read() {
                _ if traces.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading traces" } },
                None => rsx! { p { role: "status", "Loading traces" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| traces.restart() } },
                Some(Ok(page)) => rsx! {
                    if page.spans.is_empty() {
                        Empty { title: "No traces found", description: "No traces match these filters." }
                    } else {
                        div { class: "workflows-table-scroll",
                            table {
                                thead { tr { th { "Name" } th { "Trace" } th { "Entity" } th { "Started" } th { "Status" } } }
                                tbody {
                                    for trace in &page.spans {
                                        TraceRow { key: "{trace.trace_id}", trace: trace.clone(), filters: filters.clone() }
                                    }
                                }
                            }
                        }
                    }
                    TracePagination { page: page.pagination.clone().unwrap_or_default(), on_page }
                },
            }
        }
    }
}

#[component]
fn TraceRow(trace: Trace, filters: ObservabilityFilters) -> Element {
    let project = workflow_project().0;
    let entity_type = trace.entity_type.clone().unwrap_or_default();
    let entity_id = trace.entity_id.clone().unwrap_or_default();
    let href = trace_route_with_filters(&project, &trace.trace_id, filters.clone());
    let entity_href = entity_route(&project, &entity_type, &entity_id);
    rsx! {
        tr {
            td { "{trace.name.clone().unwrap_or_default()}" }
            td { Link { to: href, "{trace.trace_id}" } }
            td {
                if !entity_id.is_empty() {
                    Link { to: entity_href, "{entity_id}" }
                }
            }
            td { "{trace.started_at.clone().unwrap_or_default()}" }
            td { if trace.error.is_some() { "Error" } else if trace.ended_at.is_some() { "Success" } else { "Running" } }
        }
    }
}

fn entity_route(project: &str, entity_type: &str, entity_id: &str) -> Route {
    match entity_type {
        "workflow_run" => Route::AgentApiWorkflowDefinition {
            id: WorkflowSegment(entity_id.to_owned()),
            tab: Some("graph".into()),
            run_id: Some(WorkflowSegment(entity_id.to_owned())),
        }
        .in_project(project),
        "agent" => Route::S19ViewAgent {
            id: entity_id.to_owned(),
        },
        "tool" => Route::Tools {
            project_id: project.to_owned(),
            tool: Some(entity_id.to_owned()),
        },
        _ => traces_route(
            project,
            ObservabilityFilters {
                entity_id: Some(entity_id.to_owned()),
                ..Default::default()
            },
        ),
    }
}

#[component]
pub(super) fn TracePagination(page: Pagination, on_page: EventHandler<u64>) -> Element {
    let page_label = format!(
        "Page {} of {}",
        page.page.saturating_add(1),
        page.total.div_ceil(page.per_page.max(1)).max(1)
    );
    let previous = page.page.saturating_sub(1);
    let next = page.page.saturating_add(1);
    rsx! {
        nav { class: "workflows-pagination", aria_label: "Trace pages",
            if page.page > 0 {
                button { r#type: "button", onclick: move |_| on_page.call(previous), "Previous" }
            }
            span { "{page_label}" }
            if page.has_more && next > page.page {
                button { r#type: "button", onclick: move |_| on_page.call(next), "Next" }
            }
        }
    }
}

#[component]
pub fn ObservabilityTrace(trace_id: String, filters: ObservabilityFilters) -> Element {
    rsx! {
        for (trace_id, filters) in [(trace_id, filters)] {
            ObservabilityTraceContent { key: "{trace_id}/{filters}", trace_id, filters }
        }
    }
}

#[component]
fn ObservabilityTraceContent(trace_id: String, filters: ObservabilityFilters) -> Element {
    let project = workflow_project().0;
    let resource_id = trace_id.clone();
    let resource_project = project.clone();
    let mut trace = use_resource(move || {
        let id = resource_id.clone();
        let project = resource_project.clone();
        async move {
            get::<Value>(
                &format!("/api/observability/traces/{}", encode(&id)),
                &project,
            )
            .await
        }
    });
    let heading = format!("Trace {trace_id}");
    let list_route = traces_route(&project, filters);
    rsx! {
        main { class: "workflows-trace-detail",
            nav { aria_label: "Breadcrumb", Link { to: list_route, "Traces" } }
            h1 { "{heading}" }
            match &*trace.read() {
                _ if trace.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading trace" } },
                None => rsx! { p { role: "status", "Loading trace" } },
                Some(Err(error)) => rsx! { ReadFailure { error: error.clone(), on_retry: move |_| trace.restart() } },
                Some(Ok(trace)) => {
                    let id = trace_id.clone();
                    let span_count = trace.get("spans").and_then(Value::as_array).map_or(0, Vec::len);
                    let trace_text = format!("{trace:#}");
                    rsx! {
                        dl {
                            div { dt { "Trace ID" } dd { class: "workflows-mono", "{id}" } }
                            div { dt { "Span count" } dd { "{span_count}" } }
                        }
                        pre { class: "workflows-json", "{trace_text}" }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::agent_api_model::traces_path;
    use super::*;

    fn empty_pagination() -> Element {
        rsx! { TracePagination { page: Pagination::default(), on_page: move |_| {} } }
    }

    #[test]
    fn empty_trace_results_show_one_page() {
        let mut dom = VirtualDom::new(empty_pagination);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Page 1 of 1"), "{html}");
        assert!(!html.contains("Next"), "{html}");
    }

    fn last_representable_pagination() -> Element {
        rsx! { TracePagination { page: Pagination { page: u64::MAX, per_page: 1, total: u64::MAX, has_more: true }, on_page: move |_| {} } }
    }

    #[test]
    fn maximum_page_does_not_offer_a_nonadvancing_next_button() {
        let mut dom = VirtualDom::new(last_representable_pagination);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Previous"), "{html}");
        assert!(!html.contains("Next"), "{html}");
    }

    #[test]
    fn filters_encode_values_and_retain_paging() {
        let filters = ObservabilityFilters {
            entity_type: Some("workflow_run".to_owned()),
            entity_id: Some("a/b c".to_owned()),
            span_name: Some("step/one".to_owned()),
            date_from: Some("2027-01-01T10:00".to_owned()),
            date_to: Some("2027-01-02T11:30:45".to_owned()),
            page: 2,
            ..Default::default()
        };
        let path = filters.path(25);
        assert!(path.starts_with(
            "/api/observability/traces?page=2&perPage=25&entityType=workflow_run&entityId=a%2Fb%20c&name=step%2Fone&startedAt="
        ));
        let encoded = path.split("startedAt=").nth(1).unwrap();
        let decoded = percent_encoding::percent_decode_str(encoded)
            .decode_utf8()
            .unwrap();
        let range: Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(
            range,
            serde_json::json!({
                "start": "2027-01-01T10:00:00Z",
                "end": "2027-01-02T11:30:45Z",
                "endExclusive": true
            })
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

    #[test]
    fn route_filters_round_trip_special_characters() {
        let filters = ObservabilityFilters {
            entity_type: Some("workflow_run".to_owned()),
            entity_id: Some("a/b&c=d%e f".to_owned()),
            span_name: Some("step/one&two=three%four five".to_owned()),
            date_from: Some("2027-01-01T10:00".to_owned()),
            environment: Some("prod/us east".to_owned()),
            page: 3,
            ..Default::default()
        };
        let encoded = filters.to_string();
        assert!(!encoded.contains("a/b&c=d%e f"));
        let router_decoded = percent_encoding::percent_decode_str(&encoded)
            .decode_utf8()
            .unwrap();
        assert_eq!(ObservabilityFilters::from(router_decoded.as_ref()), filters);
        assert_eq!(FilterState::from(&filters).query(), filters);
    }

    #[test]
    fn route_filters_tolerate_unknown_and_malformed_parts() {
        let filters = ObservabilityFilters::from("unknown=value&page=not-a-number&entityId=a%2Fb");
        assert_eq!(filters.page, 0);
        assert_eq!(filters.entity_id.as_deref(), Some("a/b"));
        assert_eq!(
            ObservabilityFilters::from("search=failed"),
            ObservabilityFilters::default()
        );
        assert_eq!(
            ObservabilityFilters::from(""),
            ObservabilityFilters::default()
        );
    }
}
