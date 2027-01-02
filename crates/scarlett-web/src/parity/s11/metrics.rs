use dioxus::prelude::*;

use super::metrics_state::{
    AGENT_DURATION_METRIC, MetricsUrlState, Period, TOKEN_METRICS, WORKFLOW_DURATION_METRIC, format_count, latency_p95, rehydrate,
    storage_value, token_cost, token_total,
};
use super::ports::{
    AggregateRequest, Aggregation, ApiError, BreakdownRequest, BreakdownResponse, MetricsPort, PercentilesRequest, ScorePage,
    SortDirection, StorageCapabilities, TimeSeriesRequest, TimeSeriesResponse,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DashboardSnapshot {
    pub runs: Option<f64>,
    pub tokens: Option<TimeSeriesResponse>,
    pub agent_latency: Option<f64>,
    pub workflow_latency: Option<f64>,
    pub breakdown: Option<BreakdownResponse>,
    pub scores: Option<ScorePage>,
}

impl DashboardSnapshot {
    pub fn is_empty(&self) -> bool {
        self.runs.unwrap_or(0.0) == 0.0
            && self.tokens.as_ref().is_none_or(|tokens| token_total(&tokens.series) == 0.0)
            && self.breakdown.as_ref().is_none_or(|breakdown| breakdown.groups.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetricsLoadState {
    Loading,
    Unsupported,
    Ready(DashboardSnapshot),
    Failed(ApiError),
}

pub fn reduce_capabilities(result: Result<StorageCapabilities, ApiError>) -> Result<StorageCapabilities, MetricsLoadState> {
    match result {
        Ok(capabilities) if capabilities.supports_metrics() => Ok(capabilities),
        Ok(_) => Err(MetricsLoadState::Unsupported),
        Err(error) => Err(MetricsLoadState::Failed(error)),
    }
}

/// Route entry point: binds the real HTTP ports and mounts the dashboard.
/// The spread query preserves repeated `filter*` params and router navigation.
#[component]
pub fn MetricsScreen(project_id: String, query: String) -> Element {
    let api = use_hook(|| super::http::HttpApi::new("").metrics_port());
    rsx! {
        MetricsDashboard { project_id, api, initial_query: query.clone(), route_query: query }
    }
}

#[component]
pub fn MetricsDashboard(project_id: String, api: MetricsPort, initial_query: String, route_query: String) -> Element {
    // Storage gate first (Screen 4 §3): the URL wins, otherwise the filters saved
    // by the previous visit are rehydrated exactly once on first mount.
    let initial = use_hook(|| {
        let parsed = MetricsUrlState::parse(&initial_query);
        let key = parsed.storage_key(&project_id);
        rehydrate(&parsed, stored_filters(&key).as_deref(), &project_id)
    });
    let mut url = use_signal(|| initial.clone());
    let mut revision = use_signal(|| 0_u64);
    let mut anchor = use_signal(now_millis);
    let mut applied_route = use_signal(|| route_query.clone());
    let route_project_id = project_id.clone();
    use_effect(use_reactive!(|route_query| {
        if applied_route.peek() == &route_query {
            return;
        }
        applied_route.set(route_query.clone());
        let routed = MetricsUrlState::parse(&route_query);
        url.set(rehydrate(&routed, None, &route_project_id));
        anchor.set(now_millis());
    }));
    let current = url();
    let query = current.to_query();
    let validation = current.validation().map(str::to_owned);
    let persistence_project_id = project_id.clone();
    let navigator = use_navigator();
    use_effect(use_reactive!(|route_query| {
        let state = url();
        let key = state.storage_key(&persistence_project_id);
        persist_filters(&key, &storage_value(&persistence_project_id, &state));
        let query = state.to_query();
        // Mount and back/forward already have the canonical URL: leave history alone.
        if route_query == query {
            return;
        }
        applied_route.set(query.clone());
        let route = crate::routes::Route::ObserveMetrics {
            project_id: persistence_project_id.clone(),
            query,
        };
        if let Some(external) = navigator.replace(route) {
            tracing::warn!(?external, "Expected local metrics route");
        }
    }));
    let revision_value = revision();
    let anchor_value = anchor();
    let capabilities_api = api.clone();
    let capabilities_project_id = project_id.clone();
    let capabilities = use_resource(use_reactive!(|revision_value| {
        let api = capabilities_api.clone();
        let project_id = capabilities_project_id.clone();
        async move {
            let _ = revision_value;
            api.0.capabilities(&project_id).await
        }
    }));
    let capability_snapshot = capabilities.read().clone();
    // Plain values, not Signal/Memo identities: use_reactive reruns only when a
    // dependency's value changes. This includes the asynchronously resolved gate.
    let gate = capability_snapshot.clone();
    let data_api = api.clone();
    let data_project_id = project_id.clone();
    let data = use_resource(use_reactive!(|revision_value, query, gate, anchor_value| {
        let api = data_api.clone();
        let project_id = data_project_id.clone();
        let state = MetricsUrlState::parse(&query);
        async move {
            let _ = revision_value;
            let supported = gate
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .is_some_and(StorageCapabilities::supports_metrics);
            if !supported || state.validation().is_some() {
                return Ok(DashboardSnapshot::default());
            }
            load_dashboard(&api, &project_id, &state, anchor_value).await
        }
    }));
    rsx! {
        section { class: "metrics-dashboard", aria_labelledby: "metrics-heading",
            nav { aria_label: "Breadcrumb", a { href: format!("/factories/{}", super::encode(&project_id)), "Factory" } span { "Metrics" } }
            h1 { id: "metrics-heading", tabindex: -1, "Metrics" }
            form {
                aria_label: "Metrics filters",
                onsubmit: move |event| event.prevent_default(),
                label { r#for: "metrics-period", "Time range" }
                select {
                    id: "metrics-period",
                    value: current.period.as_str(),
                    onchange: move |event| {
                        let period = Period::parse(&event.value()).unwrap_or_default();
                        url.write().period = period;
                        if period != Period::Custom {
                            url.write().date_from = None;
                            url.write().date_to = None;
                        }
                        anchor.set(now_millis());
                        revision += 1;
                    },
                    for period in Period::ALL { option { key: "{period:?}", value: period.as_str(), "{period.label()}" } }
                }
                if current.period == Period::Custom {
                    label { r#for: "metrics-from", "From" }
                    input { id: "metrics-from", r#type: "datetime-local", value: current.date_from.clone().unwrap_or_default(), oninput: move |event| url.write().date_from = Some(event.value()) }
                    label { r#for: "metrics-to", "To" }
                    input { id: "metrics-to", r#type: "datetime-local", value: current.date_to.clone().unwrap_or_default(), oninput: move |event| url.write().date_to = Some(event.value()) }
                }
                label { r#for: "metrics-environment", "Environment" }
                input {
                    id: "metrics-environment",
                    placeholder: "Filter metrics",
                    value: current.filters.get("Environment").and_then(|values| values.first()).cloned().unwrap_or_default(),
                    oninput: move |event| set_filter(&mut url, "Environment", event.value()),
                }
                if current.has_filters() { button { r#type: "button", onclick: move |_| { url.write().clear_filters(); revision += 1; }, "Clear filters" } }
                button { r#type: "button", onclick: move |_| { anchor.set(now_millis()); revision += 1; }, "Apply" }
            }
            if let Some(message) = validation { p { role: "alert", "{message}" } }
            match &capability_snapshot {
                None => rsx! { p { role: "status", aria_label: "Loading storage capabilities", "Loading storage capabilities" } },
                Some(Err(error)) => rsx! { LoadError { title: "Failed to load metrics", error: error.clone(), retry: move |_| revision += 1 } },
                Some(Ok(capabilities)) if !capabilities.supports_metrics() => rsx! {
                    div { role: "status", class: "metrics-unsupported",
                        h2 { "Metrics are not available with your current storage" }
                        p { "Metrics require ClickHouse, DuckDB, Postgres v-next, Spanner, or in-memory storage for observability. Other relational databases and document stores do not support metrics collection." }
                        button { r#type: "button", onclick: move |_| revision += 1, "Retry" }
                    }
                },
                Some(Ok(capabilities)) => rsx! {
                    if capabilities.in_memory() {
                        div { role: "note", class: "metrics-warning",
                            h2 { "Metrics are not persisted" }
                            p { "This project uses in-memory storage for observability. Metrics will be lost on every server restart. For persistent metrics, switch the observability storage to ClickHouse, DuckDB, Postgres v-next, or Spanner." }
                        }
                    }
                    match &*data.read() {
                        None => rsx! { MetricsSkeleton {} },
                        Some(Err(error)) => rsx! { LoadError { title: "Failed to load metrics", error: error.clone(), retry: move |_| revision += 1 } },
                        Some(Ok(snapshot)) if snapshot.is_empty() => rsx! {
                            div { class: "metrics-empty",
                                if current.has_filters() { p { "No metrics match these filters" } } else { p { "No metrics yet" } }
                            }
                        },
                        Some(Ok(snapshot)) => rsx! { DashboardCards { snapshot: snapshot.clone() } },
                    }
                },
            }
        }
    }
}

fn set_filter(url: &mut Signal<MetricsUrlState>, key: &str, value: String) {
    if value.is_empty() {
        url.write().filters.remove(key);
    } else {
        url.write().filters.insert(key.to_owned(), vec![value]);
    }
}

async fn load_dashboard(api: &MetricsPort, project_id: &str, state: &MetricsUrlState, anchor: i64) -> Result<DashboardSnapshot, ApiError> {
    let filters = state.api_filters(anchor);
    let interval = state.period.interval();
    let runs = AggregateRequest {
        name: vec![AGENT_DURATION_METRIC.to_owned()],
        aggregation: Aggregation::Count,
        distinct_column: None,
        filters: Some(filters.clone()),
    };
    let tokens = TimeSeriesRequest {
        name: TOKEN_METRICS.iter().map(|(_, name)| (*name).to_owned()).collect(),
        interval,
        aggregation: Aggregation::Sum,
        filters: Some(filters.clone()),
        group_by: None,
    };
    let agent = PercentilesRequest { name: AGENT_DURATION_METRIC.to_owned(), percentiles: vec![0.5, 0.95, 0.99], interval, filters: Some(filters.clone()) };
    let workflow = PercentilesRequest { name: WORKFLOW_DURATION_METRIC.to_owned(), percentiles: vec![0.5, 0.95, 0.99], interval, filters: Some(filters.clone()) };
    let breakdown = BreakdownRequest {
        name: vec![AGENT_DURATION_METRIC.to_owned()],
        group_by: vec!["status".to_owned()],
        aggregation: Aggregation::Count,
        filters: Some(filters),
        limit: 20,
        order_direction: SortDirection::DESC,
    };
    let (runs, tokens, agent, workflow, breakdown, scores) = futures::join!(
        api.0.aggregate(project_id, runs),
        api.0.time_series(project_id, tokens),
        api.0.percentiles(project_id, agent),
        api.0.percentiles(project_id, workflow),
        api.0.breakdown(project_id, breakdown),
        api.0.scores(project_id),
    );
    Ok(DashboardSnapshot {
        runs: Some(runs?.value.unwrap_or(0.0)),
        tokens: Some(tokens?),
        agent_latency: latency_p95(&agent?),
        workflow_latency: latency_p95(&workflow?),
        breakdown: Some(breakdown?),
        scores: Some(scores?),
    })
}

#[component]
fn DashboardCards(snapshot: DashboardSnapshot) -> Element {
    let tokens = snapshot.tokens.as_ref();
    rsx! {
        div { class: "metrics-grid",
            article { class: "metric-card", h2 { "Agent runs" } p { "{format_count(snapshot.runs.unwrap_or(0.0))}" } }
            article { class: "metric-card", h2 { "Token usage" },
                p { "{format_count(tokens.map_or(0.0, |tokens| token_total(&tokens.series)))}" }
                if let Some(cost) = tokens.and_then(|tokens| token_cost(&tokens.series)) { p { "Estimated cost: {cost:.2}" } }
            }
            article { class: "metric-card", h2 { "Agent latency p95" } p { "{format_latency(snapshot.agent_latency)}" } }
            article { class: "metric-card", h2 { "Workflow latency p95" } p { "{format_latency(snapshot.workflow_latency)}" } }
            article { class: "metric-card", h2 { "Scores" },
                p { "{format_average(snapshot.scores.as_ref().and_then(ScorePage::average))}" }
            }
            article { class: "metric-card", h2 { "Breakdown" },
                if snapshot.breakdown.as_ref().is_some_and(|breakdown| breakdown.groups.is_empty()) { p { "No data" } }
                ul { for group in snapshot.breakdown.iter().flat_map(|breakdown| &breakdown.groups) {
                    li { key: "{group:?}", "{group.dimensions:?} {format_count(group.value)}" }
                } }
            }
        }
    }
}

fn format_latency(value: Option<f64>) -> String {
    value.map_or_else(|| "No data".to_owned(), |value| format!("{} ms", format_count(value)))
}

fn format_average(value: Option<f64>) -> String {
    value.map_or_else(|| "No data".to_owned(), |value| format!("{value:.2}"))
}

#[cfg(target_arch = "wasm32")]
fn stored_filters(key: &str) -> Option<String> {
    web_sys::window()?.local_storage().ok().flatten()?.get_item(key).ok().flatten()
}

#[cfg(not(target_arch = "wasm32"))]
fn stored_filters(_key: &str) -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
fn persist_filters(key: &str, value: &str) {
    if let Some(storage) = web_sys::window().and_then(|window| window.local_storage().ok().flatten()) {
        let _ = storage.set_item(key, value);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn persist_filters(_key: &str, _value: &str) {}

#[component]
fn MetricsSkeleton() -> Element {
    rsx! {
        div { class: "metrics-grid", aria_busy: true, role: "status",
            for index in 0..5 { div { key: "{index}", class: "metric-card metric-skeleton", "Loading metrics…" } }
        }
    }
}

#[component]
fn LoadError(title: &'static str, error: ApiError, retry: EventHandler<()>) -> Element {
    rsx! {
        div { role: "alert", class: "metrics-error",
            h2 { "{title}" }
            p { "{error.message}" }
            button { r#type: "button", onclick: move |_| retry.call(()), "Retry" }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn now_millis() -> i64 {
    js_sys::Date::now() as i64
}

#[cfg(not(target_arch = "wasm32"))]
fn now_millis() -> i64 {
    0
}
