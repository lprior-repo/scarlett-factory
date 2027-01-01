use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Duration as ChronoDuration;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

struct TestAuthorization;

impl RequestAuthorization for TestAuthorization {
    fn authorize<'a>(&'a self, headers: &'a HeaderMap) -> Pin<Box<dyn Future<Output = Result<RequestScope, SystemError>> + Send + 'a>> {
        Box::pin(async move {
            if !headers.contains_key("authorization") {
                return Err(SystemError::Unauthorized("Authentication required.".to_owned()));
            }
            Ok(RequestScope {
                project_id: headers.get("x-test-project").and_then(|value| value.to_str().ok()).unwrap_or("project-a").to_owned(),
                host_global_allowed: !headers.contains_key("x-test-restricted"),
            })
        })
    }
}

struct TestErrors;

impl ErrorEncoder for TestErrors {
    fn encode(&self, error: &SystemError, headers: &HeaderMap) -> Response {
        let status = error.status();
        let request_id = headers.get("x-request-id").and_then(|value| value.to_str().ok()).unwrap_or("test-request-id");
        let body = json!({
            "errors": [{"status": status.as_u16().to_string(), "title": status.canonical_reason(), "detail": error.to_string(), "request_id": request_id}],
            "request_id": request_id,
        });
        (status, [("x-request-id", request_id)], Json(body)).into_response()
    }
}

struct TestResources {
    cpu_calls: std::sync::Mutex<usize>,
}

impl HostResources for TestResources {
    fn cpu(&self) -> Result<CpuSample, SystemError> {
        let mut calls = self.cpu_calls.lock().unwrap();
        *calls += 1;
        Ok(if *calls == 1 {
            CpuSample { logical_cpus: 4, total_ticks: 200, idle_ticks: 100 }
        } else {
            CpuSample { logical_cpus: 4, total_ticks: 400, idle_ticks: 200 }
        })
    }

    fn memory(&self) -> Result<MemorySample, SystemError> {
        Ok(MemorySample { host_total_bytes: 1_000, host_used_bytes: 750, host_available_bytes: 250, cgroup: None })
    }

    fn disks(&self) -> Result<Vec<DiskSample>, SystemError> {
        Ok(vec![DiskSample { mount_point: PathBuf::from("/srv"), filesystem: "ext4".to_owned(), total_bytes: 1_000, available_bytes: 250 }])
    }
}

fn settings() -> ServerSettings {
    let mut plugin_env = BTreeMap::new();
    plugin_env.insert("CREDENTIAL".to_owned(), "s3cr3t-value".to_owned());
    let mut providers = BTreeMap::new();
    providers.insert("custom".to_owned(), ServerSandboxProviderSettings {
        enabled: true,
        plugin: Some(SandboxPluginSettings { env: plugin_env, ..SandboxPluginSettings::default() }),
    });
    ServerSettings {
        server: ServerNamespace {
            listen: ServerListenSettings::Tcp { address: "127.0.0.1:32276".to_owned() },
            api: ServerApiSettings { url: None },
            web: ServerWebSettings { enabled: true, url: "http://127.0.0.1:32276".to_owned() },
            auth: ServerAuthSettings { methods: vec![ServerAuthMethod::DevToken, ServerAuthMethod::Github], github: ServerAuthGithubSettings { allowed_usernames: vec!["alice".to_owned()] } },
            sandbox: ServerSandboxSettings { providers, host_processes: ServerHostProcessesSettings { enabled: false } },
            storage: ServerStorageSettings { root: "/srv/fabro".to_owned() },
            artifacts: ServerArtifactsSettings { prefix: "artifacts".to_owned(), store: ObjectStoreSettings::Local { root: "/srv/fabro/objects".to_owned() } },
            scheduler: ServerSchedulerSettings { max_concurrent_runs: 9 },
            logging: ServerLoggingSettings { level: None, destination: LogDestination::Stdout },
            integrations: ServerIntegrationsSettings::default(),
        },
        sandbox_provider: "local".to_owned(),
    }
}

fn record(id: &str, project_id: &str, status: RunStatus, age_hours: i64, size_bytes: u64) -> RunRecord {
    let now = Utc::now();
    RunRecord {
        started_at: Some(now - ChronoDuration::hours(age_hours + 1)),
        ended_at: Some(now - ChronoDuration::hours(age_hours)),
        size_bytes,
        workflow_name: "Simple".to_owned(),
        ..RunRecord::new(id, project_id, status)
    }
}

fn app(records: Vec<RunRecord>, configured: ServerSettings, vault: Arc<dyn SecretNameLookup>) -> (Router, Arc<SystemRunStore>) {
    let runs = Arc::new(SystemRunStore::new(records));
    let state = SystemState::new(
        runs.clone(),
        Arc::new(StaticSettings(configured)),
        vault,
        Arc::new(ResourceSampler::new(Arc::new(TestResources { cpu_calls: std::sync::Mutex::new(0) }))),
        Arc::new(TestAuthorization),
        Arc::new(TestErrors),
    );
    (register_routes(Router::new(), state), runs)
}

fn request(method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri).header("authorization", "test");
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    builder.body(body.map_or_else(Body::empty, |value| Body::from(value.to_string()))).unwrap()
}

async fn response(app: Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}

async fn json_response(app: Router, request: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, body) = response(app, request).await;
    (status, headers, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn settings_route_returns_all_namespaces_and_redacts_plugin_env() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(app, request("GET", "/api/v1/settings", None)).await;
    assert_eq!(status, StatusCode::OK);
    let server = body["server"].as_object().unwrap();
    assert_eq!(server.len(), 10);
    assert_eq!(body["server"]["listen"], json!({"type":"tcp","address":"127.0.0.1:32276"}));
    assert_eq!(body["server"]["auth"]["methods"], json!(["dev-token", "github"]));
    assert_eq!(body["server"]["scheduler"]["max_concurrent_runs"], 9);
    assert_eq!(body["server"]["sandbox"]["providers"]["custom"]["plugin"]["env"]["CREDENTIAL"], "[redacted]");
    assert!(!body.to_string().contains("s3cr3t-value"));
    assert!(body.get("features").is_none());
}

#[tokio::test]
async fn info_route_counts_only_the_callers_project() {
    let records = vec![
        record("a", "project-a", RunStatus::Running, 0, 10),
        record("b", "project-a", RunStatus::Pending, 0, 20),
        record("c", "project-b", RunStatus::Running, 0, 30),
        record("d", "project-a", RunStatus::Succeeded, 30, 40),
    ];
    let (app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(app, request("GET", "/api/v1/system/info", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runs"], json!({"total":3,"active":2,"scheduler_slots_used":1}));
    assert_eq!(body["storage_engine"], "postgres");
    assert_eq!(body["server_url"], "http://127.0.0.1:32276");
    assert_eq!(body["sandbox_provider"], "local");
    assert!(body.get("features").is_none());
}

#[tokio::test]
async fn integrations_route_reports_disabled_missing_and_blank_credentials() {
    let mut configured = settings();
    configured.server.integrations.slack.enabled = true;
    configured.server.integrations.github.enabled = true;
    let vault = VaultNameLookup::from_presence([("GITHUB_TOKEN", false), ("FABRO_SLACK_APP_TOKEN", true), ("FABRO_SLACK_BOT_TOKEN", true)]);
    let (app, _) = app(Vec::new(), configured, Arc::new(vault));
    let (status, _, body) = json_response(app, request("GET", "/api/v1/system/integrations", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"data":[
        {"provider":"github","enabled":true,"configured":false,"status":"missing_credentials","missing_credentials":["GITHUB_TOKEN"],"connection":null,"metadata":{"strategy":"token"}},
        {"provider":"slack","enabled":true,"configured":true,"status":"configured","missing_credentials":[],"connection":null,"metadata":{}}
    ]}));
}

#[tokio::test]
async fn integrations_route_uses_the_public_vault_error_and_request_id() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::failing("private store detail")));
    let mut req = request("GET", "/api/v1/system/integrations", None);
    req.headers_mut().insert("x-request-id", "req-integrations".parse().unwrap());
    let (status, headers, body) = json_response(app, req).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(headers["x-request-id"], "req-integrations");
    assert_eq!(body["errors"][0]["detail"], "secret store operation failed");
    assert_eq!(body["request_id"], "req-integrations");
    assert!(!body.to_string().contains("private store detail"));
}

#[tokio::test]
async fn resources_route_samples_cpu_memory_disk_and_managed_bytes() {
    let records = vec![record("done", "project-a", RunStatus::Succeeded, 30, 100)];
    let (app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, first) = json_response(app.clone(), request("GET", "/api/v1/system/resources", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["cpu"]["logical_cpus"], 4);
    assert_eq!(first["cpu"]["usage_percent"], Value::Null);
    assert_eq!(first["memory"]["scope"], "host");
    assert_eq!(first["memory"]["used_percent"], 75.0);
    assert_eq!(first["disk"]["mount_point"], "/srv");
    assert_eq!(first["disk"]["used_percent"], 75.0);
    assert_eq!(first["disk"]["fabro_managed_bytes"], 100);
    assert_eq!(first["disk"]["fabro_reclaimable_bytes"], 100);
    assert_eq!(first["notes"], json!([]));
    let (_, _, second) = json_response(app, request("GET", "/api/v1/system/resources", None)).await;
    assert_eq!(second["cpu"]["usage_percent"], 50.0);
    assert!(second["cpu"]["sample_window_ms"].is_i64());
}

#[tokio::test]
async fn resources_route_caches_managed_usage_without_cross_project_leaks() {
    let (app, runs) = app(vec![record("a-old", "project-a", RunStatus::Succeeded, 30, 100)], settings(), Arc::new(VaultNameLookup::default()));
    let (_, _, first) = json_response(app.clone(), request("GET", "/api/v1/system/resources", None)).await;
    assert_eq!(first["disk"]["fabro_managed_bytes"], 100);
    runs.insert(record("a-new", "project-a", RunStatus::Succeeded, 30, 900)).unwrap();
    let (_, _, cached) = json_response(app.clone(), request("GET", "/api/v1/system/resources", None)).await;
    assert_eq!(cached["disk"]["fabro_managed_bytes"], 100);
    runs.insert(record("b-new", "project-b", RunStatus::Succeeded, 30, 40)).unwrap();
    let mut project_b = request("GET", "/api/v1/system/resources", None);
    project_b.headers_mut().insert("x-test-project", "project-b".parse().unwrap());
    let (_, _, other_project) = json_response(app.clone(), project_b).await;
    assert_eq!(other_project["disk"]["fabro_managed_bytes"], 40);
    let (_, _, refreshed) = json_response(app, request("GET", "/api/v1/system/resources", None)).await;
    assert_eq!(refreshed["disk"]["fabro_managed_bytes"], 1000);
}

#[tokio::test]
async fn disk_usage_route_has_literal_summary_and_project_isolation() {
    let records = vec![
        record("finished", "project-a", RunStatus::Succeeded, 30, 100),
        record("running", "project-a", RunStatus::Running, 0, 50),
        record("foreign", "project-b", RunStatus::Succeeded, 30, 900),
    ];
    let (app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(app.clone(), request("GET", "/api/v1/system/df?verbose=true", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["summary"], json!([
        {"type":"runs","count":2,"active":1,"size_bytes":150,"reclaimable_bytes":100},
        {"type":"logs","count":0,"active":null,"size_bytes":0,"reclaimable_bytes":0},
        {"type":"other","count":null,"active":null,"size_bytes":0,"reclaimable_bytes":0}
    ]));
    assert_eq!(body["total_size_bytes"], 150);
    assert_eq!(body["total_reclaimable_bytes"], 100);
    assert_eq!(body["runs"].as_array().unwrap().len(), 2);
    assert!(!body.to_string().contains("foreign"));
    let (_, _, empty) = json_response(app, request("GET", "/api/v1/system/df", None)).await;
    assert!(empty["runs"].is_null());
}

#[tokio::test]
async fn auth_precedes_query_and_json_extractor_rejections() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let unauthenticated = Request::builder().method("GET").uri("/api/v1/system/df?verbose=maybe").body(Body::empty()).unwrap();
    let (status, _, _) = response(app.clone(), unauthenticated).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = response(app.clone(), request("GET", "/api/v1/system/df?verbose=maybe", None)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8(body).unwrap().starts_with("Failed to deserialize query string:"));
    let malformed = Request::builder().method("POST").uri("/api/v1/system/prune/runs").header("authorization", "test").header("content-type", "application/json").body(Body::from("{")).unwrap();
    let (status, _, body) = response(app, malformed).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8(body).unwrap().starts_with("Failed to parse the request body as JSON"));
}

#[tokio::test]
async fn prune_route_uses_axum_json_rejection_statuses() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let wrong_type = Request::builder().method("POST").uri("/api/v1/system/prune/runs").header("authorization", "test").header("content-type", "application/json").body(Body::from(r#"{"dry_run":"yes"}"#)).unwrap();
    let (status, _, body) = response(app.clone(), wrong_type).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(String::from_utf8(body).unwrap().starts_with("Failed to deserialize the JSON body into the target type"));
    let missing_content_type = Request::builder().method("POST").uri("/api/v1/system/prune/runs").header("authorization", "test").body(Body::from("{}")).unwrap();
    let (status, _, body) = response(app, missing_content_type).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(String::from_utf8(body).unwrap(), "Expected request with `Content-Type: application/json`");
}

#[tokio::test]
async fn repair_route_is_exactly_empty_and_requires_auth() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = response(app.clone(), request("GET", "/api/v1/system/repair/runs", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, br#"{"runs":[],"total_count":0}"#);
    let unauthenticated = Request::builder().method("GET").uri("/api/v1/system/repair/runs").body(Body::empty()).unwrap();
    let (status, headers, body) = response(app, unauthenticated).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers["x-request-id"], "test-request-id");
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["errors"][0]["detail"], "Authentication required.");
}

#[tokio::test]
async fn prune_route_dry_run_deletes_nothing_and_real_run_omits_rows() {
    let records = vec![record("finished", "project-a", RunStatus::Succeeded, 30, 100)];
    let (app, runs) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, preview) = json_response(app.clone(), request("POST", "/api/v1/system/prune/runs", Some(json!({"before":"9999"})))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview, json!({"dry_run":true,"runs":[{"run_id":"finished","dir_name":"finished","workflow_name":"Simple","size_bytes":100}],"total_count":1,"total_size_bytes":100,"deleted_count":0,"freed_bytes":0}));
    assert_eq!(runs.list("project-a").await.unwrap().len(), 1);
    let (status, _, deleted) = json_response(app, request("POST", "/api/v1/system/prune/runs", Some(json!({"dry_run":false,"before":"9999"})))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted, json!({"dry_run":false,"total_count":1,"total_size_bytes":100,"deleted_count":1,"freed_bytes":100}));
    assert!(deleted.get("runs").is_none());
    assert!(runs.list("project-a").await.unwrap().is_empty());
}

#[tokio::test]
async fn prune_route_combines_workflow_labels_before_and_orphan_filters() {
    let mut matching = record("matching", "project-a", RunStatus::Succeeded, 30, 10);
    matching.workflow_name = "Simple Deploy".to_owned();
    matching.labels.insert("env".to_owned(), "prod".to_owned());
    let mut wrong_label = matching.clone();
    wrong_label.id = "wrong-label".to_owned();
    wrong_label.labels.insert("env".to_owned(), "dev".to_owned());
    let mut wrong_workflow = matching.clone();
    wrong_workflow.id = "wrong-workflow".to_owned();
    wrong_workflow.workflow_name = "Other".to_owned();
    let mut orphan = matching.clone();
    orphan.id = "orphan".to_owned();
    orphan.orphan = true;
    let (app, _) = app(vec![matching, wrong_label, wrong_workflow, orphan], settings(), Arc::new(VaultNameLookup::default()));
    let body = json!({"before":"9999","workflow":"Simple","labels":{"env":"prod"}});
    let (status, _, preview) = json_response(app.clone(), request("POST", "/api/v1/system/prune/runs", Some(body.clone()))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["total_count"], 1);
    assert_eq!(preview["runs"][0]["run_id"], "matching");
    let mut with_orphans = body.as_object().unwrap().clone();
    with_orphans.insert("orphans".to_owned(), Value::Bool(true));
    let (_, _, preview) = json_response(app, request("POST", "/api/v1/system/prune/runs", Some(Value::Object(with_orphans)))).await;
    assert_eq!(preview["total_count"], 2);
}

#[tokio::test]
async fn prune_route_keeps_active_protected_and_foreign_runs() {
    let mut protected = record("protected", "project-a", RunStatus::Succeeded, 30, 10);
    protected.has_children = true;
    let records = vec![
        record("active", "project-a", RunStatus::Running, 0, 20),
        protected,
        record("foreign", "project-b", RunStatus::Succeeded, 30, 30),
    ];
    let (app, runs) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(app, request("POST", "/api/v1/system/prune/runs", Some(json!({"dry_run":false,"before":"9999"})))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total_count"], 0);
    assert_eq!(runs.list("project-a").await.unwrap().len(), 2);
    assert_eq!(runs.list("project-b").await.unwrap().len(), 1);
}

#[tokio::test]
async fn prune_route_validates_duration_and_default_staleness() {
    let records = vec![record("recent", "project-a", RunStatus::Succeeded, 1, 10), record("old", "project-a", RunStatus::Succeeded, 25, 20)];
    let (app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(app.clone(), request("POST", "/api/v1/system/prune/runs", Some(json!({})))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["dry_run"], true);
    assert_eq!(body["total_count"], 1);
    assert_eq!(body["runs"][0]["run_id"], "old");
    let (status, _, body) = json_response(app.clone(), request("POST", "/api/v1/system/prune/runs", Some(json!({"older_than":"7x"})))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], "invalid duration unit 'x' in '7x' (expected 'h' or 'd')");
    for (raw, expected) in [("", "empty duration string"), ("24", "invalid duration unit '4' in '24' (expected 'h' or 'd')"), ("-1d", "invalid digit found in string"), ("h", "cannot parse integer from empty string")] {
        let (status, _, body) = json_response(app.clone(), request("POST", "/api/v1/system/prune/runs", Some(json!({"older_than":raw})))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errors"][0]["detail"], expected);
    }
    let (status, _, body) = json_response(app, request("POST", "/api/v1/system/prune/runs", Some(json!({"older_than":" 7d "})))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["dry_run"], true);
}

#[tokio::test]
async fn wrong_method_and_host_global_scope_are_enforced() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = response(app.clone(), request("GET", "/api/v1/system/prune/runs", None)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(body.is_empty());
    let mut restricted = request("GET", "/api/v1/settings", None);
    restricted.headers_mut().insert("x-test-restricted", "1".parse().unwrap());
    let (status, _, _) = response(app, restricted).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[test]
fn operation_metadata_matches_the_registered_surface() {
    assert_eq!(OPERATIONS.len(), 7);
    assert_eq!(OPERATIONS.map(|operation| operation.operation_id), [
        "retrieveServerSettings",
        "getSystemInfo",
        "getSystemIntegrations",
        "getSystemResources",
        "getSystemDiskUsage",
        "getSystemRepairRuns",
        "pruneRuns",
    ]);
}
