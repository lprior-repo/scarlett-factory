use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::access::AccessFuture;
use super::memory::{StoredRecord, SystemRunStore};
use super::vault::VaultNameLookup;
use super::*;
use crate::units::contract::ApiError;

mod maintenance;

struct TestAccess;

const KNOWN_PROJECTS: [&str; 2] = ["project-a", "project-b"];

impl ProjectAccess for TestAccess {
    fn reader<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, ()> {
        Box::pin(async move {
            if parts.headers.contains_key("authorization") {
                Ok(())
            } else {
                Err(ApiError::unauthorized().into())
            }
        })
    }

    fn project<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, RequestScope> {
        Box::pin(async move {
            self.reader(parts).await?;
            let project = parts
                .headers
                .get("x-scarlett-project")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| {
                    ApiError::bad_request("Select a project with X-Scarlett-Project.")
                })?;
            if !KNOWN_PROJECTS.contains(&project) {
                return Err(ApiError::not_found("Project not found").into());
            }
            Ok(scope(project))
        })
    }
}

fn scope(project: &str) -> RequestScope {
    RequestScope {
        org_id: "local".to_owned(),
        project_id: project.to_owned(),
    }
}

struct FixedSettings(ServerSettings);

impl SettingsProvider for FixedSettings {
    fn settings(&self) -> ServerSettings {
        self.0.clone()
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
            CpuSample {
                logical_cpus: 4,
                total_ticks: 200,
                idle_ticks: 100,
            }
        } else {
            CpuSample {
                logical_cpus: 4,
                total_ticks: 400,
                idle_ticks: 200,
            }
        })
    }

    fn memory(&self) -> Result<MemorySample, SystemError> {
        Ok(MemorySample {
            host_total_bytes: 1_000,
            host_used_bytes: 750,
            host_available_bytes: 250,
            cgroup: None,
        })
    }

    fn disks(&self) -> Result<Vec<DiskSample>, SystemError> {
        Ok(vec![DiskSample {
            mount_point: PathBuf::from("/srv"),
            filesystem: "ext4".to_owned(),
            total_bytes: 1_000,
            available_bytes: 250,
        }])
    }
}

fn settings() -> ServerSettings {
    let mut plugin_env = BTreeMap::new();
    plugin_env.insert("CREDENTIAL".to_owned(), "s3cr3t-value".to_owned());
    let mut providers = BTreeMap::new();
    providers.insert(
        "custom".to_owned(),
        ServerSandboxProviderSettings {
            enabled: true,
            plugin: Some(SandboxPluginSettings {
                env: plugin_env,
                ..SandboxPluginSettings::default()
            }),
        },
    );
    ServerSettings {
        server: ServerNamespace {
            listen: ServerListenSettings::Tcp {
                address: "127.0.0.1:32276".to_owned(),
            },
            api: ServerApiSettings { url: None },
            web: ServerWebSettings {
                enabled: true,
                url: "http://127.0.0.1:32276".to_owned(),
            },
            auth: ServerAuthSettings {
                methods: vec![ServerAuthMethod::DevToken, ServerAuthMethod::Github],
                github: ServerAuthGithubSettings {
                    allowed_usernames: vec!["alice".to_owned()],
                },
            },
            sandbox: ServerSandboxSettings {
                providers,
                host_processes: ServerHostProcessesSettings { enabled: false },
            },
            storage: ServerStorageSettings {
                root: "/srv/run_api".to_owned(),
            },
            artifacts: ServerArtifactsSettings {
                prefix: "artifacts".to_owned(),
                store: ObjectStoreSettings::Local {
                    root: "/srv/run_api/objects".to_owned(),
                },
            },
            scheduler: ServerSchedulerSettings {
                max_concurrent_runs: 9,
            },
            logging: ServerLoggingSettings {
                level: None,
                destination: LogDestination::Stdout,
            },
            integrations: ServerIntegrationsSettings::default(),
        },
        sandbox_provider: "local".to_owned(),
    }
}

fn hours_ago(hours: i64) -> Timestamp {
    Timestamp::now() - SignedDuration::from_hours(hours)
}

fn record(
    id: &str,
    project_id: &str,
    status: RunStatus,
    age_hours: i64,
    size_bytes: u64,
) -> StoredRecord {
    StoredRecord {
        project_id: project_id.to_owned(),
        parent_id: None,
        repair_error: None,
        record: RunRecord {
            id: id.to_owned(),
            workflow_name: "Simple".to_owned(),
            status,
            started_at: Some(hours_ago(age_hours + 1)),
            ended_at: Some(hours_ago(age_hours)),
            size_bytes,
            labels: BTreeMap::new(),
            orphan: false,
            has_children: false,
            parent_running_or_halted: false,
            parent_scope: ParentScope::from_parent(None),
            has_queued_or_running_step: false,
            has_timer: false,
            has_held_scope: false,
        },
    }
}

fn state(
    runs: Arc<SystemRunStore>,
    configured: ServerSettings,
    vault: Arc<dyn SecretNameLookup>,
) -> SystemState {
    SystemState {
        runs,
        settings: Arc::new(FixedSettings(configured)),
        vault,
        resources: Arc::new(ResourceSampler::new(Arc::new(TestResources {
            cpu_calls: std::sync::Mutex::new(0),
        }))),
        access: Arc::new(TestAccess),
        started_at: Some(Instant::now()),
    }
}

fn app(
    records: Vec<StoredRecord>,
    configured: ServerSettings,
    vault: Arc<dyn SecretNameLookup>,
) -> (Router, Arc<SystemRunStore>) {
    let runs = Arc::new(SystemRunStore::new(records));
    (routes(state(Arc::clone(&runs), configured, vault)), runs)
}

fn request(method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("authorization", "test")
        .header("x-scarlett-project", "project-a");
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    builder
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap()
}

async fn response(app: Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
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
    assert_eq!(
        body["server"]["listen"],
        json!({"type":"tcp","address":"127.0.0.1:32276"})
    );
    assert_eq!(
        body["server"]["auth"]["methods"],
        json!(["dev-token", "github"])
    );
    assert_eq!(body["server"]["scheduler"]["max_concurrent_runs"], 9);
    assert_eq!(
        body["server"]["sandbox"]["providers"]["custom"]["plugin"]["env"]["CREDENTIAL"],
        "[redacted]"
    );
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
    assert_eq!(
        body["runs"],
        json!({"total":3,"active":2,"scheduler_slots_used":1})
    );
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
    let vault = VaultNameLookup::from_presence([
        ("GITHUB_TOKEN", false),
        ("SCARLETT_SLACK_APP_TOKEN", true),
        ("SCARLETT_SLACK_BOT_TOKEN", true),
    ]);
    let (app, _) = app(Vec::new(), configured, Arc::new(vault));
    let (status, _, body) =
        json_response(app, request("GET", "/api/v1/system/integrations", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"data":[
            {"provider":"github","enabled":true,"configured":false,"status":"missing_credentials","missing_credentials":["GITHUB_TOKEN"],"connection":null,"metadata":{"strategy":"token"}},
            {"provider":"slack","enabled":true,"configured":true,"status":"configured","missing_credentials":[],"connection":null,"metadata":{}}
        ]})
    );
}

#[tokio::test]
async fn integrations_route_uses_the_public_vault_error_and_request_id() {
    let (app, _) = app(
        Vec::new(),
        settings(),
        Arc::new(VaultNameLookup::failing("private store detail")),
    );
    let req = request("GET", "/api/v1/system/integrations", None);
    let (status, headers, body) = json_response(app, req).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body["request_id"],
        headers["x-request-id"].to_str().unwrap()
    );
    assert_eq!(body["errors"][0]["detail"], "secret store operation failed");
    assert_eq!(body["errors"][0]["request_id"], body["request_id"]);
    assert!(!body.to_string().contains("private store detail"));
}

#[tokio::test]
async fn resources_route_samples_cpu_memory_disk_and_managed_bytes() {
    let records = vec![record("done", "project-a", RunStatus::Succeeded, 30, 100)];
    let (app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, first) = json_response(
        app.clone(),
        request("GET", "/api/v1/system/resources", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["cpu"]["logical_cpus"], 4);
    assert_eq!(first["cpu"]["usage_percent"], Value::Null);
    assert_eq!(first["memory"]["scope"], "host");
    assert_eq!(first["memory"]["used_percent"], 75.0);
    assert_eq!(first["disk"]["mount_point"], "/srv");
    assert_eq!(first["disk"]["used_percent"], 75.0);
    assert_eq!(first["disk"]["scarlett_managed_bytes"], 100);
    assert_eq!(first["disk"]["scarlett_reclaimable_bytes"], 100);
    assert_eq!(first["notes"], json!([]));
    let (_, _, second) = json_response(app, request("GET", "/api/v1/system/resources", None)).await;
    assert_eq!(second["cpu"]["usage_percent"], 50.0);
    assert!(second["cpu"]["sample_window_ms"].is_i64());
}

#[tokio::test]
async fn resources_route_aggregates_managed_usage_host_globally_and_caches_per_storage_root() {
    let (app, runs) = app(
        vec![
            record("a-old", "project-a", RunStatus::Succeeded, 30, 100),
            record("b-old", "project-b", RunStatus::Succeeded, 30, 40),
        ],
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    let (_, _, first) = json_response(
        app.clone(),
        request("GET", "/api/v1/system/resources", None),
    )
    .await;
    assert_eq!(first["disk"]["scarlett_managed_bytes"], 140);
    runs.insert(record("a-new", "project-a", RunStatus::Succeeded, 30, 900));
    let (_, _, cached) = json_response(
        app.clone(),
        request("GET", "/api/v1/system/resources", None),
    )
    .await;
    assert_eq!(cached["disk"]["scarlett_managed_bytes"], 140);
    let mut project_b = request("GET", "/api/v1/system/resources", None);
    project_b
        .headers_mut()
        .insert("x-scarlett-project", "project-b".parse().unwrap());
    let (_, _, other_project) = json_response(app.clone(), project_b).await;
    assert_eq!(other_project["disk"]["scarlett_managed_bytes"], 140);
    let expiring = ResourceSampler::with_cache_ttl(
        Arc::new(TestResources {
            cpu_calls: std::sync::Mutex::new(0),
        }),
        std::time::Duration::ZERO,
    );
    let (managed, reclaimable) = expiring
        .managed_usage(runs.as_ref(), "/srv/run_api")
        .await
        .unwrap();
    assert_eq!((managed, reclaimable), (1040, 1040));
}

#[tokio::test]
async fn disk_usage_route_has_literal_summary_and_project_isolation() {
    let records = vec![
        record("finished", "project-a", RunStatus::Succeeded, 30, 100),
        record("running", "project-a", RunStatus::Running, 0, 50),
        record("foreign", "project-b", RunStatus::Succeeded, 30, 900),
    ];
    let (app, _) = app(records, settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = json_response(
        app.clone(),
        request("GET", "/api/v1/system/df?verbose=true", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["summary"],
        json!([
            {"type":"runs","count":2,"active":1,"size_bytes":150,"reclaimable_bytes":100},
            {"type":"logs","count":0,"active":null,"size_bytes":0,"reclaimable_bytes":0},
            {"type":"other","count":null,"active":null,"size_bytes":900,"reclaimable_bytes":0}
        ])
    );
    assert_eq!(body["total_size_bytes"], 1050);
    assert_eq!(body["total_reclaimable_bytes"], 100);
    assert_eq!(body["runs"].as_array().unwrap().len(), 2);
    assert!(!body.to_string().contains("foreign"));
    let (_, _, empty) = json_response(app, request("GET", "/api/v1/system/df", None)).await;
    assert!(empty["runs"].is_null());
}

#[tokio::test]
async fn auth_precedes_query_and_json_extractor_rejections() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let unauthenticated = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/system/df?verbose=maybe")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = response(app.clone(), unauthenticated).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = response(
        app.clone(),
        request("GET", "/api/v1/system/df?verbose=maybe", None),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .starts_with("Failed to deserialize query string:")
    );
    let malformed = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("POST")
        .uri("/api/v1/system/prune/runs")
        .header("authorization", "test")
        .header("x-scarlett-project", "project-a")
        .header("content-type", "application/json")
        .body(Body::from("{"))
        .unwrap();
    let (status, _, body) = response(app, malformed).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .starts_with("Failed to parse the request body as JSON")
    );
}

#[tokio::test]
async fn prune_route_uses_axum_json_rejection_statuses() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let wrong_type = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("POST")
        .uri("/api/v1/system/prune/runs")
        .header("authorization", "test")
        .header("x-scarlett-project", "project-a")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"dry_run":"yes"}"#))
        .unwrap();
    let (status, _, body) = response(app.clone(), wrong_type).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .starts_with("Failed to deserialize the JSON body into the target type")
    );
    let missing_content_type = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("POST")
        .uri("/api/v1/system/prune/runs")
        .header("authorization", "test")
        .header("x-scarlett-project", "project-a")
        .body(Body::from("{}"))
        .unwrap();
    let (status, _, body) = response(app, missing_content_type).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "Expected request with `Content-Type: application/json`"
    );
}

#[tokio::test]
async fn repair_route_reports_only_damaged_runs_in_the_selected_project() {
    let healthy = record("healthy", "project-a", RunStatus::Succeeded, 1, 10);
    let mut damaged = record("damaged", "project-a", RunStatus::Failed, 2, 20);
    damaged.repair_error = Some("invalid_history".to_owned());
    let created_at = damaged.record.started_at.unwrap();
    let mut foreign = record("foreign", "project-b", RunStatus::Failed, 3, 30);
    foreign.repair_error = Some("foreign failure".to_owned());
    let (app, _) = app(
        vec![healthy, damaged, foreign],
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    let (status, _, body) = json_response(
        app.clone(),
        request("GET", "/api/v1/system/repair/runs", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total_count"], 1);
    assert_eq!(body["runs"].as_array().unwrap().len(), 1);
    assert_eq!(body["runs"][0]["run_id"], "damaged");
    assert_eq!(body["runs"][0]["created_at"], created_at.to_string());
    assert_eq!(body["runs"][0]["error"], "invalid_history");

    let unauthenticated = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/system/repair/runs")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = response(app, unauthenticated).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key("x-request-id"));
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["errors"][0]["detail"],
        "Authentication required."
    );
}

#[tokio::test]
async fn repair_route_returns_an_empty_list_when_every_projection_loads() {
    let (app, _) = app(
        vec![record("healthy", "project-a", RunStatus::Succeeded, 1, 10)],
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    let (status, _, body) = response(app, request("GET", "/api/v1/system/repair/runs", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, br#"{"runs":[],"total_count":0}"#);
}

#[tokio::test]
async fn wrong_method_and_host_global_scope_are_enforced() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let (status, _, body) = response(
        app.clone(),
        request("GET", "/api/v1/system/prune/runs", None),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(body.is_empty());
    for path in [
        "/api/v1/settings",
        "/api/v1/system/integrations",
        "/api/v1/system/resources",
    ] {
        let mut reader = request("GET", path, None);
        reader.headers_mut().remove("x-scarlett-project");
        let (status, _, _) = response(app.clone(), reader).await;
        assert_eq!(status, StatusCode::OK, "{path} needs no project");
        let anonymous = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let (status, _, _) = response(app.clone(), anonymous).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let (status, _, _) = response(app, request("GET", "/api/v1/system/df?verbose=1", None)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn project_scoped_requests_require_x_scarlett_project() {
    let (app, _) = app(Vec::new(), settings(), Arc::new(VaultNameLookup::default()));
    let missing = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/system/df")
        .header("authorization", "test")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = json_response(app.clone(), missing).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("X-Scarlett-Project")
    );
    let unknown = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/system/df")
        .header("authorization", "test")
        .header("x-scarlett-project", "project-z")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = json_response(app, unknown).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("not found")
    );
}

#[tokio::test]
async fn info_route_uptime_measures_process_start_not_state_construction() {
    let mut state = state(
        Arc::new(SystemRunStore::default()),
        settings(),
        Arc::new(VaultNameLookup::default()),
    );
    state.started_at = Instant::now().checked_sub(Duration::from_secs(120));
    let info = |state| json_response(routes(state), request("GET", "/api/v1/system/info", None));
    let (status, _, body) = info(state.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert!((120..180).contains(&body["uptime_secs"].as_i64().unwrap()));
    state.started_at = None;
    let (status, _, body) = info(state).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["errors"][0]["detail"], "resource sampling failed");
}

#[test]
fn operation_metadata_matches_the_registered_surface() {
    let mut operations = crate::units::run_api::system_operations::OPERATIONS
        .iter()
        .map(|operation| operation.operation)
        .collect::<Vec<_>>();
    operations.sort_unstable();
    assert_eq!(
        operations,
        [
            "getSystemDiskUsage",
            "getSystemInfo",
            "getSystemIntegrations",
            "getSystemRepairRuns",
            "getSystemResources",
            "pruneRuns",
            "retrieveServerSettings",
        ]
    );
}

#[test]
fn an_absent_slack_section_is_disabled() {
    let settings = SlackIntegrationSettings::default();
    let status = vault::slack_status(&settings, &VaultNameSnapshot::default());
    assert!(!status.enabled);
    assert_eq!(status.status, "disabled");
    assert!(status.missing_credentials.is_empty());
}

#[test]
fn start_times_keep_the_upstream_offset_and_precision() {
    for (time, expected) in [
        ("2026-01-02T03:04:05Z", "2026-01-02T03:04:05+00:00"),
        ("2026-01-02T03:04:05.1Z", "2026-01-02T03:04:05.100+00:00"),
        (
            "2026-01-02T03:04:05.00012Z",
            "2026-01-02T03:04:05.000120+00:00",
        ),
    ] {
        assert_eq!(runs::rfc3339(time.parse().unwrap()), expected);
    }
}

#[tokio::test]
async fn host_usage_aggregates_all_and_only_finished_run_bytes() {
    let runs = SystemRunStore::new(vec![
        record("succeeded", "project-a", RunStatus::Succeeded, 30, 10),
        record("failed", "project-a", RunStatus::Failed, 30, 20),
        record("running", "project-a", RunStatus::Running, 30, 30),
        record("pending", "project-a", RunStatus::Pending, 30, 40),
        record("cancelled", "project-b", RunStatus::Cancelled, 30, 5),
        record("other-project", "project-b", RunStatus::Succeeded, 30, 7),
    ]);

    assert_eq!(
        runs.host_usage().await.unwrap(),
        HostRunUsage {
            database_bytes: 112,
            finished_run_bytes: 42,
        }
    );
}

#[tokio::test]
async fn a_parent_that_acquires_a_sandbox_after_planning_keeps_its_child() {
    let parent = record("parent", "project-a", RunStatus::Succeeded, 30, 10);
    let mut child = record("child", "project-a", RunStatus::Succeeded, 30, 10);
    child.parent_id = Some("parent".to_owned());
    let runs = SystemRunStore::new(vec![parent, child]);
    let scope = scope("project-a");
    let request = serde_json::from_value(json!({"dry_run": false, "before": "9999"})).unwrap();
    let plan = runs::plan_prune(&runs, &scope, &request, Timestamp::now())
        .await
        .unwrap();
    assert!(plan.rows.iter().any(|row| row.run_id == "child"));
    runs.hold_scope("parent");
    let results = runs.prune(&scope, &["child".to_owned()]).await.unwrap();
    assert_eq!(
        results.first().map(|result| result.outcome),
        Some(Deletion::Protected)
    );
    assert_eq!(runs.list(&scope).await.unwrap().len(), 2);
}
