use std::future::Future;
use std::pin::Pin;

use axum::body::to_bytes;
use axum::http::Request;
use scarlett_runtime::api_runs::definitions::{AuthMethod, CreatedRun, PreparedDefinition};
use scarlett_runtime::api_runs::versions::WorkflowVersionId;
use tower::ServiceExt;

use super::*;

fn test_principal() -> Principal {
    Principal::user(
        "https://issuer.example".to_owned(),
        "subject-1".to_owned(),
        "octocat".to_owned(),
        AuthMethod::Github,
    )
}

fn test_authority() -> RequestAuthority {
    RequestAuthority {
        organization_id: "org-1".to_owned(),
        project_id: Uuid::nil(),
        principal: test_principal(),
        can_register_versions: true,
        can_manage_runs: true,
    }
}

struct FakeAuthority;

impl Authority for FakeAuthority {
    fn authorize<'a>(
        &'a self,
        _headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<RequestAuthority, ApiError>> + Send + 'a>> {
        Box::pin(async { Ok(test_authority()) })
    }
}

struct FakeRuns {
    created: std::sync::Mutex<Vec<CreatedRun>>,
    intents: std::sync::Mutex<Vec<RunIntent>>,
}

impl FakeRuns {
    fn new() -> Self {
        Self {
            created: std::sync::Mutex::new(Vec::new()),
            intents: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl RunDefinitions for FakeRuns {
    fn create<'a>(
        &'a self,
        scope: ProjectScope,
        definition: PreparedDefinition,
        intent: RunIntent,
        principal: Principal,
    ) -> Pin<Box<dyn Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>> {
        Box::pin(async move {
            let _ = scope;
            let run = CreatedRun::submitted(&definition, principal, 1_700_000_000);
            self.intents.lock().unwrap().push(intent);
            self.created.lock().unwrap().push(run.clone());
            Ok(run)
        })
    }

    fn runs<'a>(
        &'a self,
        _scope: ProjectScope,
        _workflow_slug: String,
        _limit: usize,
        _offset: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send + 'a>>
    {
        Box::pin(async move { Ok((self.created.lock().unwrap().clone(), false)) })
    }
}

fn lazy_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/scarlett_test")
        .unwrap()
}

// Serializes the idempotent DDL so parallel tests cannot race each other.
static MIGRATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn db_pool() -> PgPool {
    let _migration = MIGRATION.lock().await;
    let url = std::env::var("SCARLETT_PG_TEST_URL").expect("SCARLETT_PG_TEST_URL is required");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect(&url)
        .await
        .unwrap();
    scarlett_runtime::flow::owner::install(&pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../../../migrations/0100-api-runs.sql"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0120-api-workflow-versions.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0170-fb12-catalog.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    pool
}

fn app_with_runs(pool: PgPool, runs: Arc<FakeRuns>) -> Router {
    router(AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), false)),
        pool,
        runs,
        authority: Arc::new(FakeAuthority),
    })
}

fn app(pool: PgPool) -> Router {
    app_with_runs(pool, Arc::new(FakeRuns::new()))
}

fn configuration_scope(scope: &ProjectScope) -> Scope {
    Scope::new(scope.org().to_owned(), scope.project())
}

fn environment_settings(marker: &str) -> super::configuration::EnvironmentSettings {
    super::configuration::EnvironmentSettings {
        provider: "docker".to_owned(),
        cwd: None,
        image: super::configuration::ImageSettings {
            docker: Some("alpine:3.20".to_owned()),
            dockerfile: None,
        },
        resources: super::configuration::ResourceSettings::default(),
        network: super::configuration::NetworkSettings::default(),
        lifecycle: super::configuration::LifecycleSettings::default(),
        labels: std::collections::HashMap::new(),
        env: std::collections::HashMap::from([("MARKER".to_owned(), marker.to_owned())]),
    }
}

async fn seed_environment(pool: &PgPool, scope: &ProjectScope, id: &str, marker: &str) {
    PgConfigurationStore::new(pool.clone(), false)
        .create(
            configuration_scope(scope),
            super::configuration::ConfigurationId::new(
                super::configuration::ConfigurationKind::Environment,
                id,
            )
            .unwrap(),
            environment_settings(marker),
        )
        .await
        .unwrap();
}

fn run_intent(version: WorkflowVersionId, environment_id: Option<&str>) -> RunIntent {
    RunIntent {
        workflow_version_id: version,
        target: scarlett_runtime::api_runs::definitions::RunTarget::None {},
        args: Default::default(),
        environment_id: environment_id.map(str::to_owned),
        manifest_settings: None,
        parent_id: None,
        title: Some("  Deploy service  ".to_owned()),
        goal: None,
    }
}

async fn create_version(pool: &PgPool) -> versions::StoredVersion {
    let scope = test_authority().scope();
    versions::create(
        pool,
        &scope,
        &WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), valid_yaml().to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        },
    )
    .await
    .unwrap()
}

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, HeaderMap, Bytes) {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let request = builder
        .body(Body::from(
            body.map(|value| value.to_string()).unwrap_or_default(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap();
    (status, headers, bytes)
}

fn valid_yaml() -> &'static str {
    "version: scarlett/v1\nname: example\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n"
}

fn manifest(source: &str) -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "cwd": "/work",
        "target": { "path": "workflow.yaml" },
        "workflows": {
            "workflow.yaml": { "source": source, "files": {} }
        },
        "parent_id": null,
        "title": null,
        "goal": null
    })
}

#[tokio::test]
async fn manifest_accepts_pinned_git_args_configs_and_files() {
    let mut request = manifest(valid_yaml());
    request["git"] = json!({
        "origin_url": "https://example.invalid/repository.git",
        "branch": "feature/manifest",
        "sha": null,
        "dirty": "unknown"
    });
    request["args"] = json!({
        "model": "model",
        "provider": "provider",
        "environment": "default",
        "verbose": true,
        "dry_run": false,
        "auto_approve": true,
        "preserve_sandbox": false,
        "label": ["one", "two"],
        "input": ["KEY=VALUE"]
    });
    request["configs"] = json!([
        {"type": "project", "path": ".fabro/config.yaml", "source": "enabled: true"},
        {"type": "user", "path": null, "source": null}
    ]);
    request["workflows"]["workflow.yaml"]["config"] = json!({
        "path": "workflow.config.yaml",
        "source": "enabled: true"
    });
    request["workflows"]["workflow.yaml"]["files"] = json!({
        "Dockerfile": {
            "content": "FROM scratch",
            "ref": {"type": "dockerfile", "original": "Dockerfile", "from": null}
        },
        "imported.yaml": {
            "content": "imported: true",
            "ref": {"type": "import", "original": "imported.yaml"}
        }
    });
    let (status, _, bytes) =
        send(app(lazy_pool()), "POST", "/api/v1/validate", Some(request)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["ok"], true);
}

#[tokio::test]
async fn manifest_rejects_fields_outside_pinned_shapes() {
    for (path, value) in [
        (
            "git",
            json!({"origin_url": "url", "branch": "main", "dirty": "sometimes"}),
        ),
        ("args", json!({"unknown": true})),
        ("configs", json!([{"type": "global"}])),
    ] {
        let mut request = manifest(valid_yaml());
        request[path] = value;
        let (status, _, _) =
            send(app(lazy_pool()), "POST", "/api/v1/validate", Some(request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "field {path}");
    }
    for files in [
        json!({"Dockerfile": {"content": "FROM scratch"}}),
        json!({"Dockerfile": {"ref": {"type": "file_inline", "original": "Dockerfile"}}}),
        json!({"Dockerfile": {"content": "FROM scratch", "ref": {"type": "url", "original": "Dockerfile"}}}),
    ] {
        let mut request = manifest(valid_yaml());
        request["workflows"]["workflow.yaml"]["files"] = files;
        let (status, _, _) =
            send(app(lazy_pool()), "POST", "/api/v1/validate", Some(request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn malformed_json_is_bad_request() {
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/runs")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{"))
        .unwrap();
    let response = app(lazy_pool()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "invalid_json");
    assert!(body["request_id"].is_string());
}

#[tokio::test]
async fn valid_json_with_wrong_shape_is_unprocessable() {
    let (status, _, bytes) = send(
        app(lazy_pool()),
        "POST",
        "/api/v1/workflow-versions",
        Some(json!({ "entrypoint": 7 })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "workflow_version_invalid");
}

#[tokio::test]
async fn dot_source_is_refused_with_typed_error() {
    let (status, _, bytes) = send(
        app(lazy_pool()),
        "POST",
        "/api/v1/validate",
        Some(manifest("digraph { a -> b }")),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "dot_source_unsupported");
}

#[tokio::test]
async fn invalid_yaml_is_validation_failure() {
    let (status, _, bytes) = send(
        app(lazy_pool()),
        "POST",
        "/api/v1/validate",
        Some(manifest("nodes: [not valid")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["detail"], "Validation failed");
}

#[tokio::test]
async fn validate_response_has_no_checks_field() {
    let (status, _, bytes) = send(
        app(lazy_pool()),
        "POST",
        "/api/v1/validate",
        Some(manifest(valid_yaml())),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(body.get("checks").is_none());
    assert_eq!(body["ok"], true);
    assert_eq!(body["workflow"]["name"], "example");
    assert!(body["workflow"]["nodes"].is_number());
}

#[tokio::test]
async fn preflight_response_includes_checks_report() {
    let (status, _, bytes) = send(
        app(lazy_pool()),
        "POST",
        "/api/v1/preflight",
        Some(manifest(valid_yaml())),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["checks"]["title"], "Run Preflight");
    assert_eq!(body["checks"]["sections"][0]["title"], "Workflow");
    let details = body["checks"]["sections"][0]["checks"][0]["details"]
        .as_array()
        .unwrap();
    assert!(details.iter().any(|detail| {
        detail["text"]
            .as_str()
            .is_some_and(|text| text.contains("Node `start`"))
            && detail["warn"] == false
    }));
}

#[tokio::test]
async fn render_returns_svg_content_type() {
    let (status, headers, bytes) = send(
        app(lazy_pool()),
        "POST",
        "/api/v1/graph/render",
        Some(json!({
            "manifest": manifest(valid_yaml()),
            "format": "svg",
            "direction": "lr"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/svg+xml");
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.starts_with("<svg"));
    assert!(text.contains("<text"));
}

#[tokio::test]
async fn graph_source_rejects_malformed_run_id() {
    let (status, _, bytes) = send(
        app(lazy_pool()),
        "GET",
        "/api/v1/runs/not-a-run/graph/source",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["detail"], "Invalid run ID.");
}

#[tokio::test]
async fn db_run_graph_source_returns_compiled_dot() {
    let pool = db_pool().await;
    let scope = test_authority().scope();
    seed_environment(&pool, &scope, "default", "marker").await;
    let stored = create_version(&pool).await;
    let state = AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), false)),
        pool: pool.clone(),
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        authority: Arc::new(FakeAuthority),
    };
    let (status, _, bytes) = send(
        router(state),
        "POST",
        "/api/v1/runs",
        Some(serde_json::to_value(run_intent(stored.id, None)).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let (status, headers, bytes) = send(
        router(AppState {
            configuration: Arc::new(PgConfigurationStore::new(pool.clone(), false)),
            pool,
            runs: Arc::new(FakeRuns::new()),
            authority: Arc::new(FakeAuthority),
        }),
        "GET",
        &format!(
            "/api/v1/runs/{}/graph/source",
            created["id"].as_str().unwrap()
        ),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "text/vnd.graphviz; charset=utf-8"
    );
    let dot = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(dot.starts_with("digraph \"example\" {"));
    assert!(dot.contains("rankdir=LR;"));
    assert!(dot.contains("\"start\" [label=\"start\"];"));
    assert!(!dot.contains("version: scarlett/v1"));
}

#[tokio::test]
async fn run_response_serializes_fabro_shape() {
    let definition = PreparedDefinition {
        run_id: Ulid(ulid::Ulid::new()),
        workflow_version_id: WorkflowVersionId::from_bytes(b"unknown-version"),
        workflow_name: "Deploy".to_owned(),
        workflow_slug: "deploy".to_owned(),
        entrypoint: "workflow.yaml".to_owned(),
        source: valid_yaml().to_owned(),
        graph_name: "deploy".to_owned(),
        node_count: 1,
        edge_count: 0,
        title: "Deploy service".to_owned(),
        goal: "ship it".to_owned(),
        target: scarlett_runtime::api_runs::definitions::RunTarget::None {},
        environment_id: "default".to_owned(),
        parent_id: None,
        labels: BTreeMap::new(),
    };
    let run = CreatedRun::submitted(&definition, test_principal(), 1_700_000_000);
    let body = serde_json::to_value(RunResponse::from_run(&run)).unwrap();
    assert_eq!(body["title"], "Deploy service");
    assert_eq!(body["lifecycle"]["status"]["kind"], "submitted");
    assert_eq!(body["created_by"]["kind"], "user");
    assert_eq!(body["created_by"]["login"], "octocat");
    assert_eq!(body["workflow"]["slug"], "deploy");
    assert_eq!(body["workflow"]["node_count"], 1);
    assert_eq!(body["ask_fabro"]["available"], false);
    assert_eq!(body["ask_fabro"]["unavailable_reason"], "no_sandbox");
    assert_eq!(body["origin"]["kind"], "api");
    assert!(body["timestamps"]["created_at"].is_string());
    assert!(body["timestamps"]["started_at"].is_null());
    assert_eq!(body["size"], "S");
}

#[tokio::test]
async fn db_create_run_persists_resolved_snapshot_before_environment_changes() {
    let pool = db_pool().await;
    let scope = test_authority().scope();
    seed_environment(&pool, &scope, "default", "before").await;
    let stored = create_version(&pool).await;
    let state = AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), false)),
        pool: pool.clone(),
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        authority: Arc::new(FakeAuthority),
    };
    let body = serde_json::to_value(run_intent(stored.id, None)).unwrap();
    let (status, _, bytes) = send(router(state), "POST", "/api/v1/runs", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["title"], "Deploy service");
    assert_eq!(body["lifecycle"]["status"]["kind"], "submitted");
    assert_eq!(body["created_by"]["kind"], "user");
    assert_eq!(body["workflow"]["slug"], "example");
    let run_id = Ulid::from_string(body["id"].as_str().unwrap()).unwrap();
    let native_scope =
        scarlett_runtime::api_runs::Scope::new(scope.org(), scope.project().to_owned()).unwrap();
    let native = scarlett_runtime::api_runs::get(
        &pool,
        &native_scope,
        scarlett_runtime::api_runs::ulid_to_uuid(run_id.0),
    )
    .await
    .unwrap();
    let snapshot = &native.context.unwrap()["manifest_settings"];
    assert_eq!(snapshot["environment"]["id"], "default");
    assert_eq!(snapshot["environment"]["env"]["MARKER"], "before");

    let environment = PgConfigurationStore::new(pool.clone(), false)
        .get(
            configuration_scope(&scope),
            super::configuration::ConfigurationId::new(
                super::configuration::ConfigurationKind::Environment,
                "default",
            )
            .unwrap(),
        )
        .await
        .unwrap();
    PgConfigurationStore::new(pool.clone(), false)
        .replace(
            configuration_scope(&scope),
            environment.id,
            environment.revision,
            environment_settings("after"),
        )
        .await
        .unwrap();
    let native = scarlett_runtime::api_runs::get(
        &pool,
        &native_scope,
        scarlett_runtime::api_runs::ulid_to_uuid(run_id.0),
    )
    .await
    .unwrap();
    assert_eq!(
        native.context.unwrap()["manifest_settings"]["environment"]["env"]["MARKER"],
        "before"
    );
}

#[tokio::test]
async fn unavailable_run_integration_uses_service_unavailable() {
    let response = definition_error(DefinitionError::IntegrationUnavailable(
        "workflow graph".to_owned(),
    ))
    .into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "integration_unavailable");
}

#[tokio::test]
async fn db_missing_and_foreign_environments_are_indistinguishable() {
    let pool = db_pool().await;
    let scope = test_authority().scope();
    seed_environment(&pool, &scope, "default", "local").await;
    let foreign = ProjectScope::new(scope.org().to_owned(), Uuid::new_v4());
    seed_environment(&pool, &foreign, "foreign", "secret").await;
    let stored = create_version(&pool).await;

    let mut responses = Vec::new();
    for id in ["missing", "foreign"] {
        let runs = Arc::new(FakeRuns::new());
        let (status, _, bytes) = send(
            app_with_runs(pool.clone(), runs.clone()),
            "POST",
            "/api/v1/runs",
            Some(serde_json::to_value(run_intent(stored.id, Some(id))).unwrap()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(runs.created.lock().unwrap().is_empty());
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_api_run_definitions WHERE org = $1 AND project_id = $2",
        )
        .bind(scope.org())
        .bind(scope.project())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(pending, 0);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["code"], "environment_not_found");
        assert_eq!(body["errors"][0]["detail"], "Environment not found.");
        responses.push((
            body["errors"][0]["code"].clone(),
            body["errors"][0]["detail"].clone(),
        ));
    }
    assert_eq!(responses[0], responses[1]);
}

#[tokio::test]
async fn db_unknown_version_is_not_found() {
    let pool = db_pool().await;
    let intent = RunIntent {
        workflow_version_id: WorkflowVersionId::from_bytes(b"unknown-version"),
        target: scarlett_runtime::api_runs::definitions::RunTarget::None {},
        args: Default::default(),
        environment_id: None,
        manifest_settings: None,
        parent_id: None,
        title: None,
        goal: None,
    };
    let (status, _, bytes) = send(
        app(pool),
        "POST",
        "/api/v1/runs",
        Some(serde_json::to_value(&intent).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "workflow_version_not_found");
}

#[tokio::test]
async fn db_workflow_version_create_is_idempotent() {
    let pool = db_pool().await;
    let version = json!({
        "entrypoint": "workflow.yaml",
        "files": { "workflow.yaml": valid_yaml() },
        "workflow_dependencies": {}
    });
    let (first_status, _, first_bytes) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/workflow-versions",
        Some(version.clone()),
    )
    .await;
    assert_eq!(first_status, StatusCode::CREATED);
    let first: Value = serde_json::from_slice(&first_bytes).unwrap();
    let (second_status, _, second_bytes) = send(
        app(pool),
        "POST",
        "/api/v1/workflow-versions",
        Some(version),
    )
    .await;
    assert_eq!(second_status, StatusCode::CREATED);
    let second: Value = serde_json::from_slice(&second_bytes).unwrap();
    assert_eq!(first["workflow_version_id"], second["workflow_version_id"]);
}
