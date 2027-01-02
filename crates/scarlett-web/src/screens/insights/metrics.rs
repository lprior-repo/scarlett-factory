mod benchmarks;

use std::collections::BTreeMap;

use dioxus::prelude::*;

use super::metrics_state::{
    AGENT_DURATION_METRIC, MetricsUrlState, Period, TOKEN_METRICS, WORKFLOW_DURATION_METRIC,
    format_count, latency_p95, rehydrate, storage_value, token_cost, token_total,
};
use super::ports::{
    AggregateRequest, AggregateResponse, Aggregation, ApiError, BreakdownRequest,
    BreakdownResponse, MetricsPort, PercentilesRequest, PercentilesResponse, ScorePage,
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
    pub errors: BTreeMap<&'static str, ApiError>,
}

impl DashboardSnapshot {
    pub fn is_empty(&self) -> bool {
        self.runs.unwrap_or(0.0) == 0.0
            && self
                .tokens
                .as_ref()
                .is_none_or(|tokens| token_total(&tokens.series) == 0.0)
            && self.agent_latency.is_none()
            && self.workflow_latency.is_none()
            && self
                .breakdown
                .as_ref()
                .is_none_or(|breakdown| breakdown.groups.is_empty())
            && self.scores.as_ref().and_then(ScorePage::average).is_none()
    }

    pub fn has_data(&self) -> bool {
        !self.is_empty() || !self.errors.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetricsLoadState {
    Loading,
    Unsupported,
    Ready(DashboardSnapshot),
    Failed(ApiError),
}

pub fn reduce_capabilities(
    result: Result<StorageCapabilities, ApiError>,
) -> Result<StorageCapabilities, MetricsLoadState> {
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
    let raw_query = super::raw_route_query();
    let query = if raw_query.is_empty() {
        query
    } else {
        raw_query
    };
    rsx! {
        if project_id.trim().is_empty() {
            super::Unconfigured { screen: super::Screen::Metrics }
        } else {
            MetricsDashboard { project_id: project_id.clone(), api, initial_query: query.clone(), route_query: query }
            benchmarks::Benchmarks { key: "{project_id}", project_id: project_id.clone() }
        }
    }
}

#[component]
pub fn MetricsDashboard(
    project_id: String,
    api: MetricsPort,
    initial_query: String,
    route_query: String,
) -> Element {
    // Storage gate first (Screen 4 §3): the URL wins, otherwise the filters saved
    // by the previous visit are rehydrated exactly once on first mount.
    let initial = use_hook(|| {
        let parsed = MetricsUrlState::parse(&initial_query);
        let key = parsed.storage_key(&project_id);
        rehydrate(&parsed, stored_filters(&key).as_deref(), &project_id)
    });
    let mut url = use_signal(|| initial.clone());
    let mut environment_draft = use_signal(|| {
        initial
            .filters
            .get("Environment")
            .and_then(|values| values.first())
            .cloned()
            .unwrap_or_default()
    });
    let mut revision = use_signal(|| 0_u64);
    let mut anchor = use_signal(now_millis);
    let mut applied_route = use_signal(|| route_query.clone());
    let route_project_id = project_id.clone();
    use_effect(use_reactive!(|route_query| {
        if **applied_route.peek() == *route_query {
            return;
        }
        applied_route.set(route_query.clone());
        let routed = MetricsUrlState::parse(&route_query);
        let next = rehydrate(&routed, None, &route_project_id);
        environment_draft.set(
            next.filters
                .get("Environment")
                .and_then(|values| values.first())
                .cloned()
                .unwrap_or_default(),
        );
        url.set(next);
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
    let capabilities = use_resource(use_reactive!(|revision_value, project_id| {
        let api = capabilities_api.clone();
        async move {
            let _ = revision_value;
            api.0.capabilities(&project_id).await
        }
    }));
    let capability_snapshot = capabilities.read().clone();
    let capabilities_pending = matches!(capabilities.state().cloned(), UseResourceState::Pending);
    // Plain values, not Signal/Memo identities: use_reactive reruns only when a
    // dependency's value changes. This includes the asynchronously resolved gate.
    let gate = capability_snapshot.clone();
    let data_api = api.clone();
    let data = use_resource(use_reactive!(
        |revision_value, query, gate, anchor_value, project_id| {
            let api = data_api.clone();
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
        }
    ));
    let data_pending = matches!(data.state().cloned(), UseResourceState::Pending);
    rsx! {
        section { class: "metrics-dashboard", aria_labelledby: "metrics-heading",
            nav { aria_label: "Breadcrumb", Link { to: crate::routes::Route::FactoryHome { project_id: project_id.clone() }, "Factory" } span { "Metrics" } }
            h1 { id: "metrics-heading", tabindex: -1, "Metrics" }
            form {
                aria_label: "Metrics filters",
                onsubmit: move |event| {
                    event.prevent_default();
                    set_filter(&mut url, "Environment", environment_draft());
                    anchor.set(now_millis());
                    revision += 1;
                },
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
                    for period in Period::ALL { option { key: "{period:?}", value: period.as_str(), selected: period == current.period, "{period.label()}" } }
                }
                if current.period == Period::Custom {
                    label { r#for: "metrics-from", "From (UTC)" }
                    input { id: "metrics-from", r#type: "datetime-local", value: current.date_from.clone().unwrap_or_default(), onchange: move |event| url.write().date_from = Some(event.value()) }
                    label { r#for: "metrics-to", "To (UTC)" }
                    input { id: "metrics-to", r#type: "datetime-local", value: current.date_to.clone().unwrap_or_default(), onchange: move |event| url.write().date_to = Some(event.value()) }
                }
                label { r#for: "metrics-environment", "Environment" }
                input {
                    id: "metrics-environment",
                    placeholder: "Filter metrics",
                    value: environment_draft(),
                    oninput: move |event| environment_draft.set(event.value()),
                }
                if current.has_filters() || !environment_draft().is_empty() { button { r#type: "button", onclick: move |_| { url.write().clear_filters(); environment_draft.set(String::new()); revision += 1; }, "Clear filters" } }
                button { r#type: "submit", "Apply" }
            }
            if let Some(message) = validation { p { role: "alert", "{message}" } }
            if capabilities_pending || capability_snapshot.is_none() {
                p { role: "status", aria_label: "Loading storage capabilities", "Loading storage capabilities" }
            } else {
                match &capability_snapshot {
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
                        if data_pending {
                            MetricsSkeleton {}
                        } else {
                            match &*data.read() {
                                None => rsx! { MetricsSkeleton {} },
                                Some(Err(error)) => rsx! { LoadError { title: "Failed to load metrics", error: error.clone(), retry: move |_| revision += 1 } },
                                Some(Ok(snapshot)) if !snapshot.has_data() => rsx! {
                                    div { class: "metrics-empty",
                                        if current.has_filters() { p { "No metrics match these filters" } } else { p { "No metrics yet" } }
                                    }
                                },
                                Some(Ok(snapshot)) => rsx! { DashboardCards { snapshot: snapshot.clone() } },
                            }
                        }
                    },
                    None => rsx! {},
                }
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

pub async fn load_dashboard(
    api: &MetricsPort,
    project_id: &str,
    state: &MetricsUrlState,
    anchor: i64,
) -> Result<DashboardSnapshot, ApiError> {
    let filters = state.api_filters(anchor);
    let interval = state.period.interval();
    let runs = AggregateRequest {
        name: vec![AGENT_DURATION_METRIC.to_owned()],
        aggregation: Aggregation::Count,
        distinct_column: None,
        filters: Some(filters.clone()),
    };
    let tokens = TimeSeriesRequest {
        name: TOKEN_METRICS
            .iter()
            .map(|(_, name)| (*name).to_owned())
            .collect(),
        interval,
        aggregation: Aggregation::Sum,
        filters: Some(filters.clone()),
        group_by: Vec::new(),
    };
    let agent = PercentilesRequest {
        name: AGENT_DURATION_METRIC.to_owned(),
        percentiles: vec![0.5, 0.95, 0.99],
        interval,
        filters: Some(filters.clone()),
    };
    let workflow = PercentilesRequest {
        name: WORKFLOW_DURATION_METRIC.to_owned(),
        percentiles: vec![0.5, 0.95, 0.99],
        interval,
        filters: Some(filters.clone()),
    };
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
    Ok(reduce_dashboard(DashboardResponses {
        runs,
        tokens,
        agent,
        workflow,
        breakdown,
        scores,
    }))
}

pub struct DashboardResponses {
    pub runs: Result<AggregateResponse, ApiError>,
    pub tokens: Result<TimeSeriesResponse, ApiError>,
    pub agent: Result<PercentilesResponse, ApiError>,
    pub workflow: Result<PercentilesResponse, ApiError>,
    pub breakdown: Result<BreakdownResponse, ApiError>,
    pub scores: Result<ScorePage, ApiError>,
}

pub fn reduce_dashboard(responses: DashboardResponses) -> DashboardSnapshot {
    let mut snapshot = DashboardSnapshot::default();
    match responses.runs {
        Ok(response) => snapshot.runs = Some(response.value.unwrap_or(0.0)),
        Err(error) => {
            snapshot.errors.insert("Agent runs", error);
        }
    }
    match responses.tokens {
        Ok(response) => snapshot.tokens = Some(response),
        Err(error) => {
            snapshot.errors.insert("Token usage", error);
        }
    }
    match responses.agent {
        Ok(response) => snapshot.agent_latency = latency_p95(&response),
        Err(error) => {
            snapshot.errors.insert("Agent latency p95", error);
        }
    }
    match responses.workflow {
        Ok(response) => snapshot.workflow_latency = latency_p95(&response),
        Err(error) => {
            snapshot.errors.insert("Workflow latency p95", error);
        }
    }
    match responses.breakdown {
        Ok(response) => snapshot.breakdown = Some(response),
        Err(error) => {
            snapshot.errors.insert("Breakdown", error);
        }
    }
    match responses.scores {
        Ok(response) => snapshot.scores = Some(response),
        Err(error) => {
            snapshot.errors.insert("Scores", error);
        }
    }
    snapshot
}

#[component]
fn DashboardCards(snapshot: DashboardSnapshot) -> Element {
    let tokens = snapshot.tokens.as_ref();
    rsx! {
        div { class: "metrics-grid",
            MetricCard { title: "Agent runs", error: snapshot.errors.get("Agent runs").cloned(),
                p { "{snapshot.runs.map_or_else(no_data, format_count)}" }
            }
            MetricCard { title: "Token usage", error: snapshot.errors.get("Token usage").cloned(),
                p { "{tokens.map_or_else(no_data, |tokens| format_count(token_total(&tokens.series)))}" }
                if let Some(cost) = tokens.and_then(|tokens| token_cost(&tokens.series)) { p { "Estimated cost: {cost:.2}" } }
            }
            MetricCard { title: "Agent latency p95", error: snapshot.errors.get("Agent latency p95").cloned(),
                p { "{format_latency(snapshot.agent_latency)}" }
            }
            MetricCard { title: "Workflow latency p95", error: snapshot.errors.get("Workflow latency p95").cloned(),
                p { "{format_latency(snapshot.workflow_latency)}" }
            }
            MetricCard { title: "Scores", error: snapshot.errors.get("Scores").cloned(),
                p { "{format_average(snapshot.scores.as_ref().and_then(ScorePage::average))}" }
            }
            MetricCard { title: "Breakdown", error: snapshot.errors.get("Breakdown").cloned(),
                if snapshot.breakdown.as_ref().is_none_or(|breakdown| breakdown.groups.is_empty()) { p { "No data" } }
                ul { for (index, group) in snapshot.breakdown.iter().flat_map(|breakdown| &breakdown.groups).enumerate() {
                    li { key: "{index}",
                        span { for (key, value) in &group.dimensions { "{key}: {super::chart::display_cell(value)} " } }
                        "{format_count(group.value)}"
                    }
                } }
            }
        }
    }
}

#[component]
fn MetricCard(title: &'static str, error: Option<ApiError>, children: Element) -> Element {
    rsx! {
        article { class: "metric-card",
            h2 { "{title}" }
            if let Some(error) = error {
                div { role: "alert", p { "Could not load {title}: {error.message}" } }
            } else {
                {children}
            }
        }
    }
}

fn no_data() -> String {
    "No data".to_owned()
}

fn format_latency(value: Option<f64>) -> String {
    value.map_or_else(
        || "No data".to_owned(),
        |value| format!("{} ms", format_count(value)),
    )
}

fn format_average(value: Option<f64>) -> String {
    value.map_or_else(|| "No data".to_owned(), |value| format!("{value:.2}"))
}

#[cfg(target_arch = "wasm32")]
fn stored_filters(key: &str) -> Option<String> {
    web_sys::window()?
        .local_storage()
        .ok()
        .flatten()?
        .get_item(key)
        .ok()
        .flatten()
}

#[cfg(not(target_arch = "wasm32"))]
fn stored_filters(_key: &str) -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
fn persist_filters(key: &str, value: &str) {
    if let Some(storage) =
        web_sys::window().and_then(|window| window.local_storage().ok().flatten())
    {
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
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}
