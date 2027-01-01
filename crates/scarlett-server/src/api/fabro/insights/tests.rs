use super::*;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request};
use std::sync::Mutex;

fn principal(projects: &[Uuid], default: Option<Uuid>) -> Principal {
    Principal {
        user_id: Uuid::new_v4(),
        org_id: Uuid::new_v4(),
        project_ids: projects.iter().copied().collect(),
        default_project_id: default,
        is_superadmin: false,
    }
}

struct FixedPrincipal(Principal);

impl PrincipalProvider for FixedPrincipal {
    fn principal(&self, _: &HeaderMap) -> BoxFuture<Result<Principal, FabroError>> {
        let principal = self.0.clone();
        Box::pin(async move { Ok(principal) })
    }
}

struct AllowProject;

impl ProjectProvider for AllowProject {
    fn require_project(&self, _: Scope) -> BoxFuture<Result<(), FabroError>> {
        Box::pin(async { Ok(()) })
    }
}

struct FixedRuns {
    run: Option<Value>,
    aggregate: Value,
}

impl RunUsageProvider for FixedRuns {
    fn run_usage(&self, _: Scope, _: Uuid) -> BoxFuture<Result<Option<Value>, FabroError>> {
        let run = self.run.clone();
        Box::pin(async move { Ok(run) })
    }

    fn aggregate_usage(&self, _: Scope) -> BoxFuture<Result<Value, FabroError>> {
        let value = self.aggregate.clone();
        Box::pin(async move { Ok(value) })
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
                created_at: timestamp(Utc::now()),
                updated_at: timestamp(Utc::now()),
            });
        }
        store
    }
}

impl InsightsStore for MemoryStore {
    fn list_queries(&self, _: Scope, page: Page) -> BoxFuture<Result<PageData<SavedQuery>, FabroError>> {
        *self.last_page.lock().unwrap() = Some(page);
        let rows = self.queries.lock().unwrap().clone();
        Box::pin(async move {
            let offset = page.offset as usize;
            let limit = page.limit as usize;
            let data = rows.iter().skip(offset).take(limit).cloned().collect::<Vec<_>>();
            let has_more = rows.len() > offset + data.len();
            Ok(PageData { data, meta: PageMeta { has_more } })
        })
    }

    fn get_query(&self, _: Scope, id: &str) -> BoxFuture<Result<Option<SavedQuery>, FabroError>> {
        let found = self.queries.lock().unwrap().iter().find(|query| query.id == id).cloned();
        Box::pin(async move { Ok(found) })
    }

    fn save_query(&self, _: Scope, input: SaveQueryInput) -> BoxFuture<Result<SavedQuery, FabroError>> {
        let query = SavedQuery {
            id: Uuid::new_v4().to_string(),
            name: input.name,
            sql: input.sql,
            created_at: timestamp(Utc::now()),
            updated_at: timestamp(Utc::now()),
        };
        self.queries.lock().unwrap().push(query.clone());
        Box::pin(async move { Ok(query) })
    }

    fn update_query(&self, _: Scope, id: &str, input: SaveQueryInput) -> BoxFuture<Result<Option<SavedQuery>, FabroError>> {
        let mut queries = self.queries.lock().unwrap();
        let Some(query) = queries.iter_mut().find(|query| query.id == id) else {
            return Box::pin(async { Ok(None) });
        };
        query.name = input.name;
        query.sql = input.sql;
        query.updated_at = timestamp(Utc::now());
        let updated = query.clone();
        Box::pin(async move { Ok(Some(updated)) })
    }

    fn delete_query(&self, _: Scope, id: &str) -> BoxFuture<Result<bool, FabroError>> {
        let mut queries = self.queries.lock().unwrap();
        let before = queries.len();
        queries.retain(|query| query.id != id);
        let deleted = queries.len() != before;
        Box::pin(async move { Ok(deleted) })
    }

    fn list_history(&self, _: Scope, page: Page) -> BoxFuture<Result<PageData<QueryHistory>, FabroError>> {
        let rows = self.history.lock().unwrap().clone();
        Box::pin(async move {
            let offset = page.offset as usize;
            let limit = page.limit as usize;
            let data = rows.iter().skip(offset).take(limit).cloned().collect::<Vec<_>>();
            let has_more = rows.len() > offset + data.len();
            Ok(PageData { data, meta: PageMeta { has_more } })
        })
    }

    fn execute(&self, _: Scope, _: &str) -> BoxFuture<Result<QueryResult, FabroError>> {
        Box::pin(async {
            Ok(QueryResult { columns: vec!["n".into()], rows: vec![vec![json!(1)]], elapsed: 0.01, row_count: 1 })
        })
    }

    fn record_history(&self, _: Scope, sql: &str, result: &QueryResult) -> BoxFuture<Result<(), FabroError>> {
        let entry = QueryHistory {
            id: Uuid::new_v4().to_string(),
            sql: sql.to_owned(),
            timestamp: timestamp(Utc::now()),
            elapsed: result.elapsed,
            row_count: result.row_count,
        };
        self.history.lock().unwrap().insert(0, entry);
        Box::pin(async { Ok(()) })
    }
}

fn state(store: Arc<MemoryStore>, principal: Principal) -> InsightsState {
    InsightsState {
        principals: Arc::new(FixedPrincipal(principal)),
        projects: Arc::new(AllowProject),
        runs: Arc::new(FixedRuns {
            run: Some(json!({"stages": [], "totals": {}, "by_model": []})),
            aggregate: json!({"totals": {"runs": 2}, "by_model": []}),
        }),
        store,
    }
}

fn request(method: &str, uri: &str, body: Option<Value>, project: Option<Uuid>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project.to_string());
    }
    builder.body(body.map_or_else(Body::empty, |value| Body::from(value.to_string()))).unwrap()
}

async fn body(response: Response) -> Value {
    let bytes = to_bytes(response.into_body(), MAX_BODY_BYTES).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn saved_query_crud_and_missing_id() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = state(store, principal(&[project], None));
    let created = create_query(State(state.clone()), request("POST", "/api/v1/insights/queries", Some(json!({"name": "N", "sql": "SELECT 1"})), Some(project))).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = body(created).await;
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], "N");
    let fetched = get_query(State(state.clone()), Path(id.clone()), {
        let mut headers = HeaderMap::new();
        headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
        headers
    }).await.unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    let updated = update_query(State(state.clone()), Path(id.clone()), request("PUT", "/", Some(json!({"name": "Updated", "sql": "SELECT 2"})), Some(project))).await.unwrap();
    let updated = body(updated).await;
    assert_eq!(updated["name"], "Updated");
    assert_eq!(updated["created_at"], created["created_at"]);
    let headers = || {
        let mut headers = HeaderMap::new();
        headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
        headers
    };
    let deleted = delete_query(State(state.clone()), Path(id.clone()), headers()).await.unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let missing = delete_query(State(state.clone()), Path(id.clone()), headers()).await.unwrap_err().into_response();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let payload = body(missing).await;
    assert_eq!(payload["errors"][0]["detail"], "Saved query not found.");
    assert!(missing_request_id(&payload));
}

#[tokio::test]
async fn oversized_body_answers_413() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = state(store, principal(&[project], None));
    let oversized = "x".repeat(MAX_BODY_BYTES + 1);
    let response = create_query(State(state), request("POST", "/api/v1/insights/queries", Some(json!({"name": "N", "sql": oversized})), Some(project))).await.unwrap_err().into_response();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body(response).await["errors"][0]["code"], "payload_too_large");
}

fn missing_request_id(payload: &Value) -> bool {
    payload["request_id"].as_str().is_some_and(|id| Uuid::parse_str(id).is_ok())
}

#[tokio::test]
async fn pagination_is_read_from_query_string_and_clamped() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::seeded());
    let state = state(store.clone(), principal(&[project], None));
    let response = list_queries(State(state.clone()), request("GET", "/api/v1/insights/queries?page[limit]=1&page[offset]=0", None, Some(project))).await.unwrap();
    let payload = body(response).await;
    assert_eq!(payload["data"].as_array().unwrap().len(), 1);
    assert_eq!(payload["meta"]["has_more"], true);
    assert_eq!(store.last_page.lock().unwrap().unwrap().limit, 1);
    list_queries(State(state.clone()), request("GET", "/api/v1/insights/queries?page[limit]=200&page[offset]=99999999", None, Some(project))).await.unwrap();
    let page = store.last_page.lock().unwrap().unwrap();
    assert_eq!((page.limit, page.offset), (100, 1_000_000));
    list_queries(State(state), request("GET", "/api/v1/insights/queries?page[limit]=0", None, Some(project))).await.unwrap();
    assert_eq!(store.last_page.lock().unwrap().unwrap().limit, 1);
}

#[tokio::test]
async fn project_scope_rules_and_errors() {
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let ambiguous = state(store.clone(), principal(&[first, second], None));
    let error = list_queries(State(ambiguous), request("GET", "/api/v1/insights/queries", None, None)).await.unwrap_err().into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let payload = body(error).await;
    assert_eq!(payload["errors"][0]["code"], "project_required");
    let single = state(store.clone(), principal(&[first], None));
    let error = list_queries(State(single), request("GET", "/api/v1/insights/queries", None, None)).await.unwrap_err().into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body(error).await["errors"][0]["code"], "project_required");
    let foreign = state(store.clone(), principal(&[first], None));
    let error = list_queries(State(foreign), request("GET", "/api/v1/insights/queries", None, Some(second))).await.unwrap_err().into_response();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert_eq!(body(error).await["errors"][0]["code"], "project_not_found");
    let malformed = state(store, principal(&[first], None));
    let mut request = request("GET", "/api/v1/insights/queries", None, None);
    request.headers_mut().insert("x-scarlett-project", HeaderValue::from_static("not-a-uuid"));
    let error = list_queries(State(malformed), request).await.unwrap_err().into_response();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn execute_records_history_newest_first() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = state(store, principal(&[project], None));
    let response = execute_query(State(state.clone()), request("POST", "/api/v1/insights/execute", Some(json!({"sql": "SELECT 1"})), Some(project))).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let payload = body(response).await;
    assert_eq!(payload["columns"], json!(["n"]));
    assert_eq!(payload["rows"], json!([[1]]));
    assert_eq!(payload["row_count"], 1);
    execute_query(State(state.clone()), request("POST", "/api/v1/insights/execute", Some(json!({"sql": "SELECT 2"})), Some(project))).await.unwrap();
    let history = list_history(State(state), request("GET", "/api/v1/insights/history", None, Some(project))).await.unwrap();
    let history = body(history).await;
    assert_eq!(history["data"][0]["sql"], "SELECT 2");
    assert_eq!(history["data"][1]["sql"], "SELECT 1");
    assert_eq!(history["data"][0]["row_count"], 1);
}

#[tokio::test]
async fn usage_endpoints_delegate_and_validate_ids() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = state(store, principal(&[project], None));
    let headers = || {
        let mut headers = HeaderMap::new();
        headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
        headers
    };
    let run = run_usage(State(state.clone()), Path(Uuid::new_v4().to_string()), headers()).await.unwrap();
    assert_eq!(run.status(), StatusCode::OK);
    assert_eq!(body(run).await["by_model"], json!([]));
    let aggregate = usage(State(state.clone()), headers()).await.unwrap();
    assert_eq!(body(aggregate).await["totals"]["runs"], 2);
    let error = run_usage(State(state), Path("not-a-ulid".into()), headers()).await.unwrap_err().into_response();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn error_responses_carry_fabro_shape_and_request_id() {
    let project = Uuid::new_v4();
    let store = Arc::new(MemoryStore::default());
    let state = state(store, principal(&[project], None));
    let mut headers = HeaderMap::new();
    headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
    let response = get_query(State(state), Path("missing".into()), headers).await.unwrap_err().into_response();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let header = response.headers().get("x-request-id").unwrap().to_str().unwrap().to_owned();
    let payload = body(response).await;
    assert_eq!(payload["errors"][0]["status"], "404");
    assert_eq!(payload["errors"][0]["title"], "Not Found");
    assert_eq!(payload["errors"][0]["detail"], "Saved query not found.");
    assert_eq!(payload["request_id"].as_str(), Some(header.as_str()));
}

async fn db_pool() -> Option<PgPool> {
    static MIGRATED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let url = std::env::var("SCARLETT_PG_TEST_URL").ok()?;
    let pool = PgPool::connect(&url).await.expect("lab database");
    MIGRATED.get_or_init(|| async {
        sqlx::raw_sql(include_str!("../../../../../migrations/0190-scarlett-api-insights.sql"))
            .execute(&pool).await.expect("migration");
    }).await;
    Some(pool)
}

fn db_scope(tag: u8) -> Scope {
    Scope {
        org_id: Uuid::from_u128(0xfb15_0000_0000_0000_0000_0000_0000_0000 + u128::from(tag)),
        project_id: Uuid::from_u128(0xfb15_0000_0000_0000_0000_0000_0000_0001 + u128::from(tag)),
    }
}

#[tokio::test]
async fn postgres_store_enforces_project_isolation() {
    let Some(pool) = db_pool().await else { return };
    let store = PostgresInsightsStore::new(pool.clone());
    let scope_a = db_scope(1);
    let scope_b = db_scope(2);
    let created = store.save_query(scope_a, SaveQueryInput { name: "A".into(), sql: "SELECT 1".into() }).await.unwrap();
    assert!(store.get_query(scope_b, &created.id).await.unwrap().is_none());
    assert!(store.list_queries(scope_b, Page::default()).await.unwrap().data.is_empty());
    assert!(!store.delete_query(scope_b, &created.id).await.unwrap());
    assert!(store.update_query(scope_b, &created.id, SaveQueryInput { name: "B".into(), sql: "SELECT 2".into() }).await.unwrap().is_none());
    let fetched = store.get_query(scope_a, &created.id).await.unwrap().unwrap();
    assert_eq!(fetched.name, "A");
    assert!(store.delete_query(scope_a, &created.id).await.unwrap());
    assert!(!store.delete_query(scope_a, &created.id).await.unwrap());
}

#[tokio::test]
async fn postgres_execute_refuses_writes_unprotected_relations_and_caps_rows() {
    let Some(pool) = db_pool().await else { return };
    sqlx::query("CREATE TABLE IF NOT EXISTS public.fb15_no_rls (value int)").execute(&pool).await.unwrap();
    sqlx::query("GRANT SELECT ON public.fb15_no_rls TO scarlett_insights_reader").execute(&pool).await.unwrap();
    let store = PostgresInsightsStore::new(pool.clone()).with_limits(Duration::from_secs(10), 2);
    let scope = db_scope(3);
    for index in 0..3 {
        store.save_query(scope, SaveQueryInput { name: format!("Q{index}"), sql: "SELECT 1".into() }).await.unwrap();
    }
    let write = store.execute(scope, "DELETE FROM scarlett_api_saved_queries").await.unwrap_err();
    assert!(matches!(write, FabroError::QueryFailed(_)));
    let unprotected = store.execute(scope, "SELECT value FROM fb15_no_rls").await.unwrap_err();
    assert!(matches!(unprotected, FabroError::QueryRejected(_)));
    let multi = store.execute(scope, "SELECT 1; SELECT 2").await.unwrap_err();
    assert!(matches!(multi, FabroError::QueryFailed(_)));
    let capped = store.execute(scope, "SELECT id FROM scarlett_api_saved_queries").await.unwrap();
    assert_eq!(capped.row_count, 2);
    assert_eq!(capped.rows.len(), 2);
    let other = store.execute(db_scope(4), "SELECT id FROM scarlett_api_saved_queries").await.unwrap();
    assert_eq!(other.row_count, 0);
    store.record_history(scope, "SELECT id FROM scarlett_api_saved_queries", &capped).await.unwrap();
    let history = store.list_history(scope, Page::default()).await.unwrap();
    assert_eq!(history.data[0].row_count, 2);
    assert!(store.list_history(db_scope(4), Page::default()).await.unwrap().data.is_empty());
    sqlx::query("DROP TABLE public.fb15_no_rls").execute(&pool).await.unwrap();
}

#[tokio::test]
async fn postgres_execute_decodes_scalars_and_empty_results() {
    let Some(pool) = db_pool().await else { return };
    let store = PostgresInsightsStore::new(pool);
    let scope = db_scope(5);
    let result = store.execute(scope, "SELECT true AS flag, 42::int8 AS n, 1.5::float8 AS f, 'x'::text AS s, NULL::text AS missing, '550e8400-e29b-41d4-a716-446655440000'::uuid AS id WHERE false").await.unwrap();
    assert_eq!(result.row_count, 0);
    assert_eq!(result.columns, vec!["flag", "n", "f", "s", "missing", "id"]);
    let result = store.execute(scope, "SELECT true AS flag, 42::int8 AS n, 1.5::float8 AS f, 'x'::text AS s, NULL::text AS missing, '550e8400-e29b-41d4-a716-446655440000'::uuid AS id").await.unwrap();
    assert_eq!(result.rows[0][0], json!(true));
    assert_eq!(result.rows[0][1], json!(42));
    assert_eq!(result.rows[0][2], json!(1.5));
    assert_eq!(result.rows[0][3], json!("x"));
    assert_eq!(result.rows[0][4], Value::Null);
    assert_eq!(result.rows[0][5], json!("550e8400-e29b-41d4-a716-446655440000"));
}
