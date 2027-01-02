use super::*;
use crate::units::contract::principal::{ApiPrincipal, PrincipalKind};
use axum::body::Body;
use axum::http::Request;
use std::sync::Mutex;

struct Projects(Vec<Uuid>);

impl ProjectProvider for Projects {
    fn resolve(&self, project_id: Uuid, org_id: String) -> BoxFuture<Result<Scope, RunApiError>> {
        let known = self.0.contains(&project_id);
        Box::pin(async move {
            if known && org_id == "org" {
                Ok(Scope { org_id, project_id })
            } else {
                Err(RunApiError::ProjectNotFound)
            }
        })
    }
}

struct FixedRuns {
    run: Option<Value>,
    aggregate: Value,
}

impl RunRecords for FixedRuns {
    fn run_usage(&self, _: Scope, _: Uuid) -> BoxFuture<Result<Option<Value>, RunApiError>> {
        let run = self.run.clone();
        Box::pin(async move { Ok(run) })
    }

    fn aggregate_usage(&self, _: Scope, _: UsageWindow) -> BoxFuture<Result<Value, RunApiError>> {
        let value = self.aggregate.clone();
        Box::pin(async move { Ok(value) })
    }

    fn insight_runs(&self, _: Scope) -> BoxFuture<Result<Vec<Value>, RunApiError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Default)]
struct MemoryStore {
    queries: Mutex<Vec<SavedQuery>>,
    history: Mutex<Vec<QueryHistory>>,
    last_page: Mutex<Option<Page>>,
}

impl MemoryStore {
    fn seeded() -> Self {
        let store = Self::default();
        for index in 0..3 {
            store.queries.lock().unwrap().push(SavedQuery {
                id: format!("q{index}"),
                name: format!("Query {index}"),
                sql: "SELECT 1".into(),
                created_at: timestamp(jiff::Timestamp::now()),
                updated_at: timestamp(jiff::Timestamp::now()),
            });
        }
        store
    }
}

impl InsightsStore for MemoryStore {
    fn list_queries(
        &self,
        _: &Scope,
        page: Page,
    ) -> BoxFuture<Result<PageData<SavedQuery>, RunApiError>> {
        *self.last_page.lock().unwrap() = Some(page);
        let rows = self.queries.lock().unwrap().clone();
        Box::pin(async move {
            let offset = page.offset as usize;
            let limit = page.limit as usize;
            let data = rows
                .iter()
                .skip(offset)
                .take(limit)
                .cloned()
                .collect::<Vec<_>>();
            let has_more = rows.len() > offset + data.len();
            Ok(PageData {
                data,
                meta: PageMeta { has_more },
            })
        })
    }

    fn get_query(&self, _: &Scope, id: &str) -> BoxFuture<Result<Option<SavedQuery>, RunApiError>> {
        let found = self
            .queries
            .lock()
            .unwrap()
            .iter()
            .find(|query| query.id == id)
            .cloned();
        Box::pin(async move { Ok(found) })
    }

    fn save_query(
        &self,
        _: &Scope,
        input: SaveQueryInput,
    ) -> BoxFuture<Result<SavedQuery, RunApiError>> {
        let query = SavedQuery {
            id: Uuid::new_v4().to_string(),
            name: input.name,
            sql: input.sql,
            created_at: timestamp(jiff::Timestamp::now()),
            updated_at: timestamp(jiff::Timestamp::now()),
        };
        self.queries.lock().unwrap().push(query.clone());
        Box::pin(async move { Ok(query) })
    }

    fn update_query(
        &self,
        _: &Scope,
        id: &str,
        input: SaveQueryInput,
    ) -> BoxFuture<Result<Option<SavedQuery>, RunApiError>> {
        let mut queries = self.queries.lock().unwrap();
        let Some(query) = queries.iter_mut().find(|query| query.id == id) else {
            return Box::pin(async { Ok(None) });
        };
        query.name = input.name;
        query.sql = input.sql;
        query.updated_at = timestamp(jiff::Timestamp::now());
        let updated = query.clone();
        Box::pin(async move { Ok(Some(updated)) })
    }

    fn delete_query(&self, _: &Scope, id: &str) -> BoxFuture<Result<bool, RunApiError>> {
        let mut queries = self.queries.lock().unwrap();
        let before = queries.len();
        queries.retain(|query| query.id != id);
        let deleted = queries.len() != before;
        Box::pin(async move { Ok(deleted) })
    }

    fn list_history(
        &self,
        _: &Scope,
        page: Page,
    ) -> BoxFuture<Result<PageData<QueryHistory>, RunApiError>> {
        let rows = self.history.lock().unwrap().clone();
        Box::pin(async move {
            let offset = page.offset as usize;
            let limit = page.limit as usize;
            let data = rows
                .iter()
                .skip(offset)
                .take(limit)
                .cloned()
                .collect::<Vec<_>>();
            let has_more = rows.len() > offset + data.len();
            Ok(PageData {
                data,
                meta: PageMeta { has_more },
            })
        })
    }

    fn execute(&self, _: &Scope, _: &str) -> BoxFuture<Result<QueryResult, RunApiError>> {
        Box::pin(async {
            Ok(QueryResult {
                columns: vec!["n".into()],
                rows: vec![vec![json!(1)]],
                elapsed: 0.01,
                row_count: 1,
                truncated: false,
            })
        })
    }

    fn record_history(
        &self,
        _: &Scope,
        sql: &str,
        result: &QueryResult,
    ) -> BoxFuture<Result<(), RunApiError>> {
        let entry = QueryHistory {
            id: Uuid::new_v4().to_string(),
            sql: sql.to_owned(),
            timestamp: timestamp(jiff::Timestamp::now()),
            elapsed: result.elapsed,
            row_count: result.row_count,
        };
        self.history.lock().unwrap().insert(0, entry);
        Box::pin(async { Ok(()) })
    }
}

fn fixture_state(store: Arc<MemoryStore>, projects: &[Uuid]) -> InsightsState {
    InsightsState {
        projects: Arc::new(Projects(projects.to_vec())),
        runs: Arc::new(FixedRuns {
            run: Some(json!({"stages": [], "totals": {}, "by_model": []})),
            aggregate: json!({"totals": {"runs": 2}, "by_model": []}),
        }),
        store,
    }
}

fn request(method: &str, uri: &str, body: Option<Value>, project: Option<Uuid>) -> Request<Body> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri);
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project.to_string());
    }
    let mut request = builder
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    if let Some(project) = project {
        request.extensions_mut().insert(ApiPrincipal::new(
            "org",
            "user",
            vec![project],
            Some(project),
            PrincipalKind::Token {
                credential_id: Uuid::new_v4(),
            },
        ));
    }
    request
}

fn worker_request(request: &mut Request<Body>, project: Uuid) {
    request.extensions_mut().insert(ApiPrincipal::new(
        "org",
        "worker",
        vec![project],
        Some(project),
        PrincipalKind::Worker {
            credential_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
        },
    ));
}

async fn body(response: Response) -> Value {
    let bytes = to_bytes(response.into_body(), MAX_BODY_BYTES)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn saved_query_crud_and_missing_id() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = fixture_state(store, &[project]);
    let created = create_query(
        State(state.clone()),
        request(
            "POST",
            "/api/v1/insights/queries",
            Some(json!({"name": "N", "sql": "SELECT 1"})),
            Some(project),
        ),
    )
    .await
    .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = body(created).await;
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], "N");
    let fetched = get_query(
        State(state.clone()),
        Path(id.clone()),
        request("GET", "/api/v1/insights/queries/id", None, Some(project)),
    )
    .await
    .unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    let updated = update_query(
        State(state.clone()),
        Path(id.clone()),
        request(
            "PUT",
            "/",
            Some(json!({"name": "Updated", "sql": "SELECT 2"})),
            Some(project),
        ),
    )
    .await
    .unwrap();
    let updated = body(updated).await;
    assert_eq!(updated["name"], "Updated");
    assert_eq!(updated["created_at"], created["created_at"]);
    let deleted = delete_query(
        State(state.clone()),
        Path(id.clone()),
        request("DELETE", "/api/v1/insights/queries/id", None, Some(project)),
    )
    .await
    .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let missing = delete_query(
        State(state.clone()),
        Path(id.clone()),
        request("DELETE", "/api/v1/insights/queries/id", None, Some(project)),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let payload = body(missing).await;
    assert_eq!(payload["errors"][0]["detail"], "Saved query not found.");
    assert!(missing_request_id(&payload));
}

#[tokio::test]
async fn oversized_body_answers_413() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = fixture_state(store, &[project]);
    let oversized = "x".repeat(MAX_BODY_BYTES + 1);
    let response = create_query(
        State(state),
        request(
            "POST",
            "/api/v1/insights/queries",
            Some(json!({"name": "N", "sql": oversized})),
            Some(project),
        ),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        body(response).await["errors"][0]["code"],
        "payload_too_large"
    );
}

fn missing_request_id(payload: &Value) -> bool {
    payload["request_id"]
        .as_str()
        .is_some_and(|id| Uuid::parse_str(id).is_ok())
}

#[tokio::test]
async fn pagination_is_read_from_query_string_and_clamped() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::seeded());
    let state = fixture_state(store.clone(), &[project]);
    let response = list_queries(
        State(state.clone()),
        request(
            "GET",
            "/api/v1/insights/queries?page[limit]=1&page[offset]=0",
            None,
            Some(project),
        ),
    )
    .await
    .unwrap();
    let payload = body(response).await;
    assert_eq!(payload["data"].as_array().unwrap().len(), 1);
    assert_eq!(payload["meta"]["has_more"], true);
    assert_eq!(store.last_page.lock().unwrap().unwrap().limit, 1);
    list_queries(
        State(state.clone()),
        request(
            "GET",
            "/api/v1/insights/queries?page[limit]=200&page[offset]=99999999",
            None,
            Some(project),
        ),
    )
    .await
    .unwrap();
    let page = store.last_page.lock().unwrap().unwrap();
    assert_eq!((page.limit, page.offset), (100, 1_000_000));
    list_queries(
        State(state),
        request(
            "GET",
            "/api/v1/insights/queries?page[limit]=0",
            None,
            Some(project),
        ),
    )
    .await
    .unwrap();
    assert_eq!(store.last_page.lock().unwrap().unwrap().limit, 1);
}

#[tokio::test]
async fn project_scope_rules_and_errors() {
    let project = Uuid::new_v4();
    let other = Uuid::new_v4();
    let state = fixture_state(Arc::new(MemoryStore::default()), &[project, other]);
    let mut foreign = request("GET", "/api/v1/usage", None, Some(other));
    foreign.extensions_mut().insert(ApiPrincipal::new(
        "org",
        "user",
        vec![project],
        Some(project),
        PrincipalKind::Token {
            credential_id: Uuid::new_v4(),
        },
    ));
    assert_eq!(
        usage(State(state.clone()), foreign)
            .await
            .unwrap_err()
            .into_response()
            .status(),
        StatusCode::NOT_FOUND
    );
    let mut worker = request("GET", "/api/v1/usage", None, Some(project));
    worker_request(&mut worker, project);
    assert_eq!(
        usage(State(state), worker)
            .await
            .unwrap_err()
            .into_response()
            .status(),
        StatusCode::FORBIDDEN
    );
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let ambiguous = fixture_state(store.clone(), &[first, second]);
    let error = list_queries(
        State(ambiguous),
        request("GET", "/api/v1/insights/queries", None, None),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let payload = body(error).await;
    assert_eq!(payload["errors"][0]["code"], "project_required");
    let single = fixture_state(store.clone(), &[first]);
    let error = list_queries(
        State(single),
        request("GET", "/api/v1/insights/queries", None, None),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body(error).await["errors"][0]["code"], "project_required");
    let foreign = fixture_state(store.clone(), &[first]);
    let error = list_queries(
        State(foreign),
        request("GET", "/api/v1/insights/queries", None, Some(second)),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert_eq!(body(error).await["errors"][0]["code"], "project_not_found");
    let malformed = fixture_state(store, &[first]);
    let mut request = request("GET", "/api/v1/insights/queries", None, None);
    request.headers_mut().insert(
        "x-scarlett-project",
        axum::http::HeaderValue::from_static("not-a-uuid"),
    );
    let error = list_queries(State(malformed), request)
        .await
        .unwrap_err()
        .into_response();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn execute_records_history_newest_first() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = fixture_state(store, &[project]);
    let response = execute_query(
        State(state.clone()),
        request(
            "POST",
            "/api/v1/insights/execute",
            Some(json!({"sql": "SELECT 1"})),
            Some(project),
        ),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let payload = body(response).await;
    assert_eq!(payload["columns"], json!(["n"]));
    assert_eq!(payload["rows"], json!([[1]]));
    assert_eq!(payload["row_count"], 1);
    execute_query(
        State(state.clone()),
        request(
            "POST",
            "/api/v1/insights/execute",
            Some(json!({"sql": "SELECT 2"})),
            Some(project),
        ),
    )
    .await
    .unwrap();
    let history = list_history(
        State(state),
        request("GET", "/api/v1/insights/history", None, Some(project)),
    )
    .await
    .unwrap();
    let history = body(history).await;
    assert_eq!(history["data"][0]["sql"], "SELECT 2");
    assert_eq!(history["data"][1]["sql"], "SELECT 1");
    assert_eq!(history["data"][0]["row_count"], 1);
}

#[tokio::test]
async fn usage_endpoints_delegate_and_validate_ids() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = fixture_state(store, &[project]);
    let run = run_usage(
        State(state.clone()),
        Path(scarlett_runtime::api_runs::uuid_to_ulid(Uuid::new_v4()).to_string()),
        request("GET", "/api/v1/runs/id/usage", None, Some(project)),
    )
    .await
    .unwrap();
    assert_eq!(run.status(), StatusCode::OK);
    assert_eq!(body(run).await["by_model"], json!([]));
    let aggregate = usage(
        State(state.clone()),
        request("GET", "/api/v1/usage", None, Some(project)),
    )
    .await
    .unwrap();
    assert_eq!(body(aggregate).await["totals"]["runs"], 2);
    let error = run_usage(
        State(state),
        Path("not-a-ulid".into()),
        request("GET", "/api/v1/runs/id/usage", None, Some(project)),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn aggregate_usage_validates_time_windows() {
    let project = Uuid::new_v4();
    let state = fixture_state(Arc::new(MemoryStore::default()), &[project]);
    for uri in [
        "/api/v1/usage?startDate=bad",
        "/api/v1/usage?endDate=bad",
        "/api/v1/usage?startDate=2026-01-02T00%3A00%3A00Z&endDate=2026-01-01T00%3A00%3A00Z",
        "/api/v1/usage?startDate=2026-01-01T00%3A00%3A00Z&startDate=2026-01-02T00%3A00%3A00Z",
    ] {
        let response = usage(
            State(state.clone()),
            request("GET", uri, None, Some(project)),
        )
        .await
        .unwrap_err()
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
    let response = usage(
        State(state),
        request(
            "GET",
            "/api/v1/usage?startDate=2026-01-01T00%3A00%3A00Z&endDate=2026-01-02T00%3A00%3A00Z",
            None,
            Some(project),
        ),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn error_responses_carry_run_api_shape_and_request_id() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = fixture_state(store, &[project]);
    let response = get_query(
        State(state),
        Path("missing".into()),
        request(
            "GET",
            "/api/v1/insights/queries/missing",
            None,
            Some(project),
        ),
    )
    .await
    .unwrap_err()
    .into_response();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let header = response
        .headers()
        .get("x-request-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let payload = body(response).await;
    assert_eq!(payload["errors"][0]["status"], "404");
    assert_eq!(payload["errors"][0]["title"], "Not Found");
    assert_eq!(payload["errors"][0]["detail"], "Saved query not found.");
    assert_eq!(payload["request_id"].as_str(), Some(header.as_str()));
}
