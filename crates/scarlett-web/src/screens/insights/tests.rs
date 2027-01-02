use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use dioxus::core::{AttributeValue, DynamicNode, NoOpMutations, TemplateAttribute, TemplateNode};
use dioxus::prelude::*;
use serde_json::json;

use super::chart::ChartGeometry;
use super::editor::{EditorDraft, EditorModel, EditorRetry, ResultView, numeric_column};
use super::keyboard::{insert_tab, utf16_offset};
use super::metrics::DashboardResponses;
use super::metrics_state::{
    MetricsUrlState, Period, latency_p95, parse_datetime, rehydrate, storage_value, token_cost,
    token_total,
};
use super::ports::*;
use super::templates::{InsightsPlaceholder, NewInsight};

struct TestInsightsApi;

impl InsightsApi for TestInsightsApi {
    fn list_queries<'a>(
        &'a self,
        _: &'a str,
        _: u32,
        _: u32,
    ) -> PortFuture<'a, Result<SavedQueryPage, ApiError>> {
        Box::pin(async {
            Ok(SavedQueryPage {
                data: Vec::new(),
                meta: PageMeta::default(),
            })
        })
    }

    fn get_query<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
    ) -> PortFuture<'a, Result<SavedQuery, ApiError>> {
        Box::pin(async { Err(ApiError::http(404, "Query not found")) })
    }

    fn save_query<'a>(
        &'a self,
        _: &'a str,
        _: Option<&'a str>,
        _: SaveQueryRequest,
    ) -> PortFuture<'a, Result<SavedQuery, ApiError>> {
        Box::pin(async { Err(ApiError::permanent("Not implemented in fixture")) })
    }

    fn delete_query<'a>(&'a self, _: &'a str, _: &'a str) -> PortFuture<'a, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }

    fn execute_query<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
    ) -> PortFuture<'a, Result<QueryResult, ApiError>> {
        Box::pin(async { Ok(QueryResult::default()) })
    }

    fn list_history<'a>(
        &'a self,
        _: &'a str,
        _: u32,
        _: u32,
    ) -> PortFuture<'a, Result<HistoryPage, ApiError>> {
        Box::pin(async {
            Ok(HistoryPage {
                data: Vec::new(),
                meta: PageMeta::default(),
            })
        })
    }
}

fn port() -> InsightsPort {
    InsightsPort::new(Arc::new(TestInsightsApi))
}

#[test]
fn registration_exposes_three_distinct_destinations() {
    let registration = super::registration();
    assert_eq!(registration.screens.len(), 3);
    assert!(
        registration
            .screens
            .iter()
            .any(|screen| screen.path == "/factories/:project_id/insights?:sql&:name&:query")
    );
    assert!(
        registration
            .screens
            .iter()
            .any(|screen| screen.path == "/factories/:project_id/observe/metrics?:..query")
    );
}

#[test]
fn editor_rejects_blank_and_unchanged_saves() {
    let draft = EditorDraft::default();
    let mut model = EditorModel::new(draft.clone());
    model.saved = Some(draft.clone());
    assert_eq!(model.begin_save(), Err("No changes to save".to_owned()));
    model.draft.name = " ".to_owned();
    assert_eq!(model.begin_save(), Err("Query name is required".to_owned()));
    model.draft.name = "Daily failures".to_owned();
    assert!(model.begin_save().is_ok());
    assert!(!EditorDraft::default().can_save(false, Some(&EditorDraft::default())));
}

#[test]
fn editor_preserves_results_and_marks_unknown_outcomes() {
    let result = QueryResult {
        columns: vec!["name".to_owned(), "duration".to_owned()],
        rows: vec![vec![json!("build"), json!(2.5)]],
        elapsed: 0.25,
        row_count: 1,
        rows_read: None,
        bytes_read: None,
    };
    let mut model = EditorModel::new(EditorDraft::default());
    model.finish_run(Ok(result.clone()));
    model.begin_run().unwrap();
    model.finish_run(Err(ApiError::transport("connection lost")));
    assert_eq!(model.result, Some(result));
    assert!(model.outcome_unknown);
    assert_eq!(model.error.unwrap().message, "connection lost");
}

#[test]
fn editor_retries_the_captured_request_not_the_edited_draft() {
    let mut model = EditorModel::new(EditorDraft::default());
    let request = model.begin_save().unwrap();
    model.finish_save(Err(ApiError::transport("connection lost")));
    model.draft.name = "Changed after failure".to_owned();
    assert_eq!(model.retry(), Some(EditorRetry::Save(request.clone())));
    assert_eq!(model.begin_retry(), Ok(EditorRetry::Save(request)));
    assert!(model.saving);

    let mut model = EditorModel::new(EditorDraft::default());
    let sql = model.begin_run().unwrap();
    model.finish_run(Err(ApiError::transport("connection lost")));
    model.draft.sql = "SELECT 2".to_owned();
    assert_eq!(model.begin_retry(), Ok(EditorRetry::Run(sql)));
    assert!(model.running);

    let mut model = EditorModel::new(EditorDraft::default());
    model.query_id = Some("query-a".to_owned());
    assert_eq!(model.request_delete(), Ok("query-a".to_owned()));
    model.finish_delete(Err(ApiError::transport("connection lost")));
    model.draft.name = "Changed after delete failure".to_owned();
    assert_eq!(
        model.begin_retry(),
        Ok(EditorRetry::Delete("query-a".to_owned()))
    );
    assert!(model.error.is_some());
    assert!(!model.deleting);
}

#[test]
fn editor_delete_retry_waits_for_confirmation_and_preserves_failure() {
    let mut model = EditorModel::new(EditorDraft::default());
    model.query_id = Some("query-a".to_owned());
    let request = model.request_delete().unwrap();
    assert_eq!(request, "query-a");
    assert!(model.deleting);
    assert_eq!(
        model.request_delete(),
        Err("Another query operation is already in progress".to_owned())
    );
    model.finish_delete(Err(ApiError::transport("connection lost")));
    assert_eq!(model.begin_retry(), Ok(EditorRetry::Delete(request)));
    assert!(model.error.is_some());
    assert!(!model.deleting);
    model.finish_delete(Err(ApiError::transport("connection lost again")));
    model.query_id = Some("query-b".to_owned());
    assert_eq!(
        model.begin_retry().unwrap_err(),
        "The query selection changed. Reopen the query before deleting it."
    );
}

#[test]
fn editor_rejects_a_new_save_after_an_unknown_create() {
    let mut model = EditorModel::new(EditorDraft::default());
    model.begin_save().unwrap();
    model.finish_save(Err(ApiError::transport("connection lost")));
    assert!(
        model
            .begin_save()
            .unwrap_err()
            .contains("outcome is unknown")
    );
    assert_eq!(
        model.retry().and_then(|retry| match retry {
            EditorRetry::Save(request) => Some(request.id),
            _ => None,
        }),
        Some(None)
    );
}

#[test]
fn chart_scales_all_rows_and_signed_values() {
    let result = QueryResult {
        columns: vec!["name".to_owned(), "value".to_owned()],
        rows: (0..=20)
            .map(|index| vec![json!(index.to_string()), json!(f64::from(index) - 10.0)])
            .collect(),
        ..QueryResult::default()
    };
    let geometry = ChartGeometry::new(&result, 1);
    assert!(geometry.width >= 1000.0);
    assert_eq!(geometry.minimum, -10.0);
    assert_eq!(geometry.maximum, 10.0);
    assert!(geometry.bar(-10.0).1 > 0.0);
    assert_eq!(geometry.ticks().len(), 5);
    let nulls = QueryResult {
        columns: vec!["name".to_owned(), "value".to_owned()],
        rows: vec![vec![json!("none"), json!(null)]],
        ..QueryResult::default()
    };
    let geometry = ChartGeometry::new(&nulls, 1);
    assert!(geometry.bar(f64::NAN).1 >= 0.0);
    assert!(geometry.bar(f64::INFINITY).1 >= 0.0);
}

#[test]
fn editor_supports_table_chart_and_tab_insertion() {
    let result = QueryResult {
        columns: vec!["name".to_owned(), "duration".to_owned()],
        rows: vec![vec![json!("build"), json!(2.5)]],
        elapsed: 0.25,
        row_count: 1,
        rows_read: Some(3),
        bytes_read: Some(20),
    };
    assert_eq!(numeric_column(&result), Some(1));
    let late_numeric = QueryResult {
        columns: vec!["name".to_owned(), "value".to_owned()],
        rows: vec![
            vec![json!("empty"), json!(null)],
            vec![json!("full"), json!(2.0)],
        ],
        ..QueryResult::default()
    };
    assert_eq!(numeric_column(&late_numeric), Some(1));
    assert_eq!(insert_tab("ab", 1, 1), ("a  b".to_owned(), 3));
    assert_eq!(utf16_offset("a😀b", 3), 1);
    assert_eq!(utf16_offset("a😀b", 5), 3);
    assert_eq!(utf16_offset("a😀b", 6), 4);
    assert_eq!(ResultView::default(), ResultView::Chart);
}

#[test]
fn metrics_url_round_trips_period_dates_and_repeated_filters() {
    let query = "period=custom&dateFrom=2027-01-01T00%3A00&dateTo=2027-01-02T00%3A00&filterEnvironment=production&filterEnvironment=staging&filterTags=a%2Bb";
    let state = MetricsUrlState::parse(query);
    assert_eq!(state.period, Period::Custom);
    assert_eq!(state.filters["Environment"], vec!["production", "staging"]);
    assert_eq!(MetricsUrlState::parse(&state.to_query()), state);
    assert_eq!(state.timestamp(0).start, 1798761600000);
    assert_eq!(state.timestamp(0).end, 1798848000000);
}

#[test]
fn metrics_validation_and_storage_rehydration_are_scoped() {
    let mut state = MetricsUrlState {
        period: Period::Custom,
        ..MetricsUrlState::default()
    };
    assert_eq!(
        state.validation(),
        Some("Choose a start or end date for the custom range")
    );
    state.date_from = Some("2027-01-03T00:00".to_owned());
    state.date_to = Some("2027-01-02T00:00".to_owned());
    assert_eq!(
        state.validation(),
        Some("The start date must be before the end date")
    );
    state.date_from = Some("not-a-date".to_owned());
    assert_eq!(state.validation(), Some("Enter valid custom range dates"));
    state.date_from = Some("2027-01-01T00:00".to_owned());
    state
        .filters
        .insert("Unsupported".to_owned(), vec!["value".to_owned()]);
    assert_eq!(
        state.validation(),
        Some("One or more metric filters are not supported")
    );
    state.filters.clear();
    state
        .filters
        .insert("Environment".to_owned(), vec!["production".to_owned()]);
    let stored = storage_value("project-a", &state);
    let restored = rehydrate(&MetricsUrlState::default(), Some(&stored), "project-a");
    assert_eq!(restored.filters, state.filters);
    assert!(!rehydrate(&MetricsUrlState::default(), Some(&stored), "project-b").has_filters());
}

#[test]
fn datetime_parser_handles_offsets_and_rejects_invalid_dates() {
    assert_eq!(parse_datetime("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_datetime("1970-01-01T01:00:00+01:00"), Some(0));
    assert_eq!(parse_datetime("2027-02-29T00:00"), None);
    assert_eq!(parse_datetime("not-a-date"), None);
}

#[test]
fn unsupported_capabilities_do_not_fall_back_to_metrics() {
    let capabilities = StorageCapabilities {
        observability_storage_type: Some(json!("ObservabilityStoragePostgres")),
        capabilities: Some(CapabilityFlags { metrics: None }),
    };
    assert!(!capabilities.supports_metrics());
    assert!(!capabilities.in_memory());
}

#[test]
fn local_postgres_capabilities_enable_metrics() {
    let capabilities = StorageCapabilities {
        observability_storage_type: Some(json!("pg")),
        capabilities: Some(CapabilityFlags {
            metrics: Some(false),
        }),
    };
    assert!(capabilities.supports_metrics());

    let disabled = StorageCapabilities {
        observability_storage_type: Some(json!(null)),
        capabilities: Some(CapabilityFlags {
            metrics: Some(false),
        }),
    };
    assert!(!disabled.supports_metrics());
}

#[derive(Clone, PartialEq, Props)]
struct EditorFixtureProps {
    api: InsightsPort,
}

#[derive(Clone, Debug, PartialEq, Routable)]
enum FixtureRoute {
    #[layout(FixtureLayout)]
    #[route("/")]
    FixturePage {},
}

#[component]
fn FixturePage() -> Element {
    rsx! {}
}

#[derive(Clone, PartialEq)]
enum FixtureRequest {
    Editor(InsightsPort),
    New(String, InsightsPort),
    Placeholder(String),
}

#[component]
fn FixtureLayout() -> Element {
    let request = use_context::<FixtureRequest>();
    match request {
        FixtureRequest::Editor(api) => {
            rsx! { super::editor::InsightsEditor { project_id: "project-a".to_owned(), api, initial_name: None, initial_sql: None, initial_query: None } }
        }
        FixtureRequest::New(project_id, api) => rsx! { NewInsight { project_id, api } },
        FixtureRequest::Placeholder(project_id) => rsx! { super::templates::InsightsPlaceholder { project_id } },
    }
}

fn router_fixture() -> Element {
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/").with_prefix("/dioxus")) as Rc<dyn dioxus::history::History>,
            Router::<FixtureRoute> {}
        }
    }
}

#[component]
fn EditorFixture(props: EditorFixtureProps) -> Element {
    use_context_provider(|| FixtureRequest::Editor(props.api.clone()));
    router_fixture()
}

#[derive(Clone, PartialEq, Props)]
struct NewFixtureProps {
    project_id: String,
    api: InsightsPort,
}

#[component]
fn NewFixture(props: NewFixtureProps) -> Element {
    use_context_provider(|| FixtureRequest::New(props.project_id.clone(), props.api.clone()));
    router_fixture()
}

#[derive(Clone, PartialEq, Props)]
struct PlaceholderFixtureProps {
    project_id: String,
}

#[component]
fn PlaceholderFixture(props: PlaceholderFixtureProps) -> Element {
    use_context_provider(|| FixtureRequest::Placeholder(props.project_id.clone()));
    router_fixture()
}

#[test]
fn placeholder_vdom_links_to_local_insights() {
    let mut dom = VirtualDom::new_with_props(
        PlaceholderFixture,
        PlaceholderFixtureProps {
            project_id: "project-a".to_owned(),
        },
    );
    dom.rebuild(&mut NoOpMutations);
    let (text, elements) = observe_dom(&dom);
    let text = text.join(" ");
    assert!(text.contains("Not available yet"));
    assert!(text.contains("Insights is on the map but not built yet."));
    assert!(elements.iter().any(|element| {
        element
            .get("href")
            .is_some_and(|href| href == "/dioxus/factories/project-a/insights")
    }));
}

#[test]
fn editor_vdom_renders_accessible_controls() {
    let mut dom = VirtualDom::new_with_props(EditorFixture, EditorFixtureProps { api: port() });
    dom.rebuild(&mut NoOpMutations);
    let (text, elements) = observe_dom(&dom);
    let text = text.join(" ");
    for expected in [
        "Insights",
        "Saved Queries",
        "History",
        "Run duration by workflow",
        "SQL AI",
        "Save",
        "Run",
        "New Query",
    ] {
        assert!(text.contains(expected), "missing {expected} in {text}");
    }
    assert!(elements.iter().any(|element| {
        element.get("tag").is_some_and(|tag| tag == "textarea")
            && element
                .get("aria-label")
                .is_some_and(|label| label == "SQL query")
    }));
    assert!(elements.iter().any(|element| {
        element
            .get("href")
            .is_some_and(|href| href == "/dioxus/factories/project-a/insights/new")
    }));
}

#[test]
fn new_query_vdom_links_every_template_to_real_editor() {
    let mut dom = VirtualDom::new_with_props(
        NewFixture,
        NewFixtureProps {
            project_id: "project/a".to_owned(),
            api: port(),
        },
    );
    dom.rebuild(&mut NoOpMutations);
    let (text, elements) = observe_dom(&dom);
    let text = text.join(" ");
    for expected in [
        "New Query",
        "Start from a template",
        "Daily failure rate",
        "Top repos by activity",
        "Write my own report with SQL",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
    assert!(
        elements.iter().any(
            |element| element.get("href").is_some_and(|href| href.starts_with(
                "/dioxus/factories/project%2Fa/insights?name=Daily%20failure%20rate&sql="
            ))
        )
    );
}

#[test]
fn dashboard_empty_state_includes_latency_scores_and_errors() {
    let mut snapshot = super::metrics::DashboardSnapshot::default();
    assert!(snapshot.is_empty());
    assert!(!snapshot.has_data());
    snapshot
        .errors
        .insert("Agent runs", ApiError::transport("offline"));
    assert!(snapshot.is_empty());
    assert!(snapshot.has_data());
    snapshot.errors.clear();
    snapshot.agent_latency = Some(12.0);
    assert!(!snapshot.is_empty());
    snapshot.agent_latency = None;
    snapshot.scores = Some(ScorePage {
        scores: vec![Score {
            score: Some(0.8),
            ..Score::default()
        }],
    });
    assert!(!snapshot.is_empty());
}

#[test]
fn score_rows_decode_observability_field_names() {
    let page: ScorePage = serde_json::from_value(json!({
        "scores": [{"scoreId":"score-a","scorerId":"quality","score":0.75,"dataType":"numeric"}],
        "pagination": {"page":0,"perPage":50,"total":1,"hasMore":false}
    }))
    .unwrap();
    assert_eq!(page.scores[0].id, "score-a");
    assert_eq!(page.scores[0].name, "quality");
    assert_eq!(page.average(), Some(0.75));
}

#[test]
fn metrics_filters_and_requests_use_server_field_names() {
    let mut state = MetricsUrlState::default();
    state
        .filters
        .insert("RootEntityType".to_owned(), vec!["workflow_run".to_owned()]);
    state.filters.insert(
        "Tags".to_owned(),
        vec!["release".to_owned(), "review".to_owned()],
    );
    let filters = state.api_filters(1_000);
    let request = AggregateRequest {
        name: vec!["scarlett_agent_duration_ms".to_owned()],
        aggregation: Aggregation::Count,
        distinct_column: None,
        filters: Some(filters),
    };
    let body = serde_json::to_value(request).unwrap();
    assert_eq!(body["name"], json!(["scarlett_agent_duration_ms"]));
    assert_eq!(body["aggregation"], json!("count"));
    assert_eq!(body["filters"]["rootEntityType"], json!("workflow_run"));
    assert_eq!(body["filters"]["tags"], json!(["release", "review"]));
    assert_eq!(
        body["filters"]["timestamp"]["start"],
        json!(1_000 - 86_400_000)
    );
    assert_eq!(body["filters"]["timestamp"]["endExclusive"], json!(true));
    let time_series = TimeSeriesRequest {
        name: vec!["scarlett_model_total_input_tokens".to_owned()],
        interval: Interval::OneHour,
        aggregation: Aggregation::Sum,
        filters: None,
        group_by: Vec::new(),
    };
    assert!(
        serde_json::to_value(time_series)
            .unwrap()
            .get("groupBy")
            .is_none()
    );
}

#[test]
fn metric_responses_decode_server_payloads() {
    let aggregate: AggregateResponse = serde_json::from_value(json!({
        "value":3,"estimatedCost":1.5,"costUnit":"USD"
    }))
    .unwrap();
    assert_eq!(aggregate.value, Some(3.0));
    assert_eq!(aggregate.estimated_cost, Some(1.5));
    let tokens: TimeSeriesResponse = serde_json::from_value(json!({
        "series":[{"name":"tokens","costUnit":"USD","points":[{
            "timestamp":"2027-01-01T00:00:00.000Z","value":4,"estimatedCost":0.5
        }]}]
    }))
    .unwrap();
    assert_eq!(token_total(&tokens.series), 4.0);
    assert_eq!(token_cost(&tokens.series), Some(0.5));
    let percentiles: PercentilesResponse = serde_json::from_value(json!({
        "series":[{"percentile":0.95,"points":[{
            "timestamp":"2027-01-01T00:00:00.000Z","value":42
        }]}]
    }))
    .unwrap();
    assert_eq!(latency_p95(&percentiles), Some(42.0));
    let breakdown: BreakdownResponse = serde_json::from_value(json!({
        "groups":[{"dimensions":{"environment":"production"},"value":2,
            "estimatedCost":null,"costUnit":null}]
    }))
    .unwrap();
    assert_eq!(breakdown.groups[0].value, 2.0);
}

#[test]
fn insights_urls_use_run_api_paths_scoping_and_pagination() {
    assert_eq!(
        super::http::insights_url("", "/queries", "project/a", Some((25, 50))),
        "/api/v1/insights/queries?projectId=project%2Fa&page%5Blimit%5D=25&page%5Boffset%5D=50"
    );
    assert_eq!(
        super::http::insights_url("", "/history", "project-a", Some((10, 20))),
        "/api/v1/insights/history?projectId=project-a&page%5Blimit%5D=10&page%5Boffset%5D=20"
    );
    assert_eq!(
        super::http::insights_url("https://example.test/", "/history", "project-a", None),
        "https://example.test/api/v1/insights/history?projectId=project-a"
    );
}

#[test]
fn editor_reset_invalidates_pending_work_and_clears_project_state() {
    let mut model = EditorModel::for_project("project-a", EditorDraft::default());
    model.query_id = Some("query-a".to_owned());
    model.result = Some(QueryResult {
        columns: vec!["value".to_owned()],
        rows: vec![vec![json!(1)]],
        ..QueryResult::default()
    });
    let stale_generation = model.generation;
    model.begin_run().unwrap();
    model.reset("project-b", EditorDraft::default());
    assert_eq!(model.project_id, "project-b");
    assert_ne!(model.generation, stale_generation);
    assert_eq!(model.query_id, None);
    assert_eq!(model.result, None);
    assert!(!model.running);
    assert_eq!(model.error, None);
}

#[test]
fn selecting_a_saved_query_makes_the_loaded_draft_clean() {
    let mut model = EditorModel::for_project("project-a", EditorDraft::default());
    let generation = model.generation;
    model.select_query(SavedQuery {
        id: "query-a".to_owned(),
        name: "Saved name".to_owned(),
        sql: "SELECT 1".to_owned(),
        created_at: None,
        updated_at: None,
    });
    assert_ne!(model.generation, generation);
    assert_eq!(model.query_id.as_deref(), Some("query-a"));
    assert_eq!(model.saved, Some(model.draft.clone()));
    assert_eq!(model.begin_save(), Err("No changes to save".to_owned()));
}

#[test]
fn selecting_while_delete_is_pending_invalidates_the_original_dialog_target() {
    let mut model = EditorModel::for_project("project-a", EditorDraft::default());
    model.select_query(SavedQuery {
        id: "query-a".to_owned(),
        name: "Query A".to_owned(),
        sql: "SELECT 1".to_owned(),
        created_at: None,
        updated_at: None,
    });
    let stale_target = model.delete_target();
    assert_eq!(model.request_delete(), Ok("query-a".to_owned()));
    model.select_query(SavedQuery {
        id: "query-b".to_owned(),
        name: "Query B".to_owned(),
        sql: "SELECT 2".to_owned(),
        created_at: None,
        updated_at: None,
    });
    assert!(!model.owns_delete_target(stale_target.as_ref().unwrap()));
    assert_ne!(model.delete_target(), stale_target.clone());
    assert!(!model.deleting);
    assert_eq!(model.failed_delete, None);
    assert!(model.retry().is_none());
    assert_eq!(
        model.finish_delete_for("project-a", stale_target.as_ref().unwrap(), Ok(())),
        None
    );
    assert_eq!(model.query_id.as_deref(), Some("query-b"));
    assert_eq!(model.draft.name, "Query B");
    let current_target = model.delete_target();
    assert_eq!(current_target.as_ref().unwrap().query_id, "query-b");
    assert_eq!(model.request_delete(), Ok("query-b".to_owned()));
}

#[test]
fn a_failed_create_cannot_retry_with_the_edited_draft() {
    let mut model = EditorModel::new(EditorDraft::default());
    let original = model.begin_save().unwrap();
    model.finish_save(Err(ApiError::transport("connection lost")));
    model.draft.sql = "SELECT 2".to_owned();
    assert_eq!(model.begin_retry(), Ok(EditorRetry::Save(original)));
    model.finish_save(Err(ApiError::permanent("still unavailable")));
    assert_eq!(model.retry(), None);
}

#[test]
fn chart_preserves_null_rows_and_handles_a_constant_column() {
    let result = QueryResult {
        columns: vec!["name".to_owned(), "value".to_owned()],
        rows: vec![
            vec![json!("first"), json!(null)],
            vec![json!("second"), json!(5)],
            vec![json!("third"), json!(5)],
        ],
        ..QueryResult::default()
    };
    let geometry = ChartGeometry::new(&result, 1);
    assert_eq!(geometry.minimum, 0.0);
    assert_eq!(geometry.maximum, 5.0);
    assert!(geometry.ticks().iter().all(|tick| tick.value.is_finite()));
    assert_eq!(geometry.zero_y, 200.0);
    assert_eq!(geometry.bar(5.0), (20.0, 180.0));
    assert_eq!(geometry.bar(f64::NAN), (200.0, 0.0));
    let empty = QueryResult {
        columns: vec!["name".to_owned(), "value".to_owned()],
        rows: vec![vec![json!("none"), json!(null)]],
        ..QueryResult::default()
    };
    let geometry = ChartGeometry::new(&empty, 1);
    assert_eq!(geometry.bar(0.0).1, 0.0);
    assert_eq!(geometry.bar(f64::INFINITY).1, 0.0);
}

fn successful_dashboard() -> DashboardResponses {
    DashboardResponses {
        runs: Ok(AggregateResponse {
            value: Some(3.0),
            ..AggregateResponse::default()
        }),
        tokens: Ok(TimeSeriesResponse::default()),
        agent: Ok(PercentilesResponse::default()),
        workflow: Ok(PercentilesResponse::default()),
        breakdown: Ok(BreakdownResponse::default()),
        scores: Ok(ScorePage::default()),
    }
}

#[test]
fn dashboard_reduction_keeps_successful_cards_when_one_request_fails() {
    let mut responses = successful_dashboard();
    responses.tokens = Err(ApiError::http(503, "tokens unavailable"));
    responses.scores = Err(ApiError::transport("scores unavailable"));
    let snapshot = super::metrics::reduce_dashboard(responses);
    assert_eq!(snapshot.runs, Some(3.0));
    assert_eq!(snapshot.errors.len(), 2);
    assert_eq!(snapshot.errors["Token usage"].message, "tokens unavailable");
    assert!(snapshot.has_data());
    assert!(!snapshot.is_empty());
}

#[test]
fn dashboard_reduction_reports_latency_as_data() {
    let mut responses = successful_dashboard();
    responses.runs = Ok(AggregateResponse::default());
    responses.agent = Ok(PercentilesResponse {
        series: vec![PercentileSeries {
            percentile: 0.95,
            points: vec![PercentilePoint {
                timestamp: "2027-01-01T00:00:00Z".to_owned(),
                value: Some(42.0),
            }],
        }],
    });
    let snapshot = super::metrics::reduce_dashboard(responses);
    assert_eq!(snapshot.agent_latency, Some(42.0));
    assert_eq!(latency_p95(&PercentilesResponse::default()), None);
    assert!(!snapshot.is_empty());
}

#[test]
fn metrics_capability_reduction_distinguishes_unsupported_from_failed() {
    assert!(matches!(
        super::metrics::reduce_capabilities(Err(ApiError::http(503, "offline"))),
        Err(super::metrics::MetricsLoadState::Failed(_))
    ));
    assert!(matches!(
        super::metrics::reduce_capabilities(Ok(StorageCapabilities::default())),
        Err(super::metrics::MetricsLoadState::Unsupported)
    ));
}

#[test]
fn raw_query_is_decoded_exactly_once() {
    let pairs = super::decode_query(
        "name=Daily%20failure%20rate&sql=SELECT%20%27a%26b%27%20%2B%20x&query=q%2526z",
    );
    assert_eq!(
        pairs,
        vec![
            ("name".to_owned(), "Daily failure rate".to_owned()),
            ("sql".to_owned(), "SELECT 'a&b' + x".to_owned()),
            ("query".to_owned(), "q%26z".to_owned()),
        ]
    );
}

#[test]
fn route_params_prefer_the_raw_query_over_decoded_props() {
    let (name, sql, query) = super::editor::resolve_route_params(
        "name=Raw%20name&sql=SELECT%20%27a%26b%27",
        Some("Already decoded".to_owned()),
        None,
        Some("query-id".to_owned()),
    );
    assert_eq!(name.as_deref(), Some("Raw name"));
    assert_eq!(sql.as_deref(), Some("SELECT 'a&b'"));
    assert_eq!(query.as_deref(), Some("query-id"));

    let (name, sql, query) = super::editor::resolve_route_params(
        "",
        Some("prop name".to_owned()),
        Some("prop sql".to_owned()),
        None,
    );
    assert_eq!(name.as_deref(), Some("prop name"));
    assert_eq!(sql.as_deref(), Some("prop sql"));
    assert_eq!(query, None);
}

#[test]
fn metrics_url_state_roundtrips_raw_encoded_filters() {
    let state =
        MetricsUrlState::parse("period=7d&filterEnvironment=prod%26staging&filterTags=a%2Bb");
    assert_eq!(state.period, Period::SevenDays);
    assert_eq!(
        state.filters.get("Environment"),
        Some(&vec!["prod&staging".to_owned()])
    );
    assert_eq!(state.filters.get("Tags"), Some(&vec!["a+b".to_owned()]));
    assert_eq!(
        MetricsUrlState::parse(&state.to_query()),
        state,
        "decoding the encoded query must preserve values"
    );
}

#[test]
fn insights_paths_are_router_relative() {
    assert_eq!(
        super::editor::insights_path("project/a"),
        "/factories/project%2Fa/insights"
    );
    assert_eq!(
        super::editor::insights_new_path("project-a"),
        "/factories/project-a/insights/new"
    );
    let template = &super::templates::TEMPLATES[1];
    assert_eq!(
        super::editor::template_path("project-a", template),
        format!(
            "/factories/project-a/insights?name=Daily%20failure%20rate&sql={}",
            super::encode(template.sql)
        )
    );
}

fn observe_dom(dom: &VirtualDom) -> (Vec<String>, Vec<HashMap<String, String>>) {
    let root = dom.base_scope().root_node();
    let mut nodes = root
        .template
        .roots
        .iter()
        .map(|node| (root, node))
        .collect::<Vec<_>>();
    let mut text = Vec::new();
    let mut elements = Vec::new();
    while let Some((vnode, template)) = nodes.pop() {
        match template {
            TemplateNode::Text { text: value } => text.push((*value).to_owned()),
            TemplateNode::Element {
                tag,
                attrs,
                children,
                ..
            } => {
                let mut attributes = HashMap::new();
                attributes.insert("tag".to_owned(), (*tag).to_owned());
                for attribute in *attrs {
                    match attribute {
                        TemplateAttribute::Static { name, value, .. } => {
                            attributes.insert((*name).to_owned(), (*value).to_owned());
                        }
                        TemplateAttribute::Dynamic { id } => {
                            for attribute in vnode.dynamic_attrs.get(*id).into_iter().flatten() {
                                let value = match &attribute.value {
                                    AttributeValue::Text(value) => Some(value.clone()),
                                    AttributeValue::Bool(value) => Some(value.to_string()),
                                    _ => None,
                                };
                                if let Some(value) = value {
                                    attributes.insert(attribute.name.to_owned(), value);
                                }
                            }
                        }
                    }
                }
                elements.push(attributes);
                nodes.extend(children.iter().map(|child| (vnode, child)));
            }
            TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                DynamicNode::Text(value) => text.push(value.value.clone()),
                DynamicNode::Placeholder(_) => {}
                DynamicNode::Fragment(fragment) => {
                    nodes.extend(fragment.iter().flat_map(|child| {
                        child.template.roots.iter().map(move |node| (child, node))
                    }));
                }
                DynamicNode::Component(component) => {
                    if let Some(child) = component.mounted_scope(*id, vnode, dom) {
                        let child = child.root_node();
                        nodes.extend(child.template.roots.iter().map(|node| (child, node)));
                    }
                }
            },
        }
    }
    (text, elements)
}
