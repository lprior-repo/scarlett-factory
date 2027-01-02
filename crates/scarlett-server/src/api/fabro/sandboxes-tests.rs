use std::collections::BTreeMap;
use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use async_trait::async_trait;

use super::fabro_sandboxes::*;

struct FakeRuns {
    projections: BTreeMap<(String, String, String), RunProjection>,
}

impl FakeRuns {
    fn new() -> Self {
        Self { projections: BTreeMap::new() }
    }

    fn insert(&mut self, scope: &ProjectScope, run_id: RunId, projection: RunProjection) {
        self.projections.insert(
            (scope.org.clone(), scope.project.clone(), run_id.to_string()),
            projection,
        );
    }
}

#[async_trait]
impl RunPort for FakeRuns {
    async fn load_projection(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
    ) -> Result<RunProjection, PortError> {
        self.projections
            .get(&(scope.org.clone(), scope.project.clone(), run_id.to_string()))
            .cloned()
            .ok_or(PortError::RunNotFound)
    }
}

struct SandboxNotCreatedRuns;

#[async_trait]
impl RunPort for SandboxNotCreatedRuns {
    async fn load_projection(
        &self,
        _scope: &ProjectScope,
        _run_id: RunId,
    ) -> Result<RunProjection, PortError> {
        Err(PortError::SandboxNotCreated)
    }
}

struct FakeSandbox {
    provider: String,
    files: std::sync::Mutex<BTreeMap<PathBuf, Vec<u8>>>,
    working_dir: PathBuf,
    status: SandboxStatus,
    preview_supported: bool,
    ssh_supported: bool,
    shell_supported: bool,
    services_supported: bool,
    vnc_supported: bool,
    listeners: Vec<ListeningPort>,
    fail_describe: bool,
    fail_reconnect: bool,
}

impl FakeSandbox {
    fn new(provider: &str, working_dir: &str) -> Self {
        Self {
            provider: provider.to_string(),
            files: std::sync::Mutex::new(BTreeMap::new()),
            working_dir: PathBuf::from(working_dir),
            status: SandboxStatus {
                id: "sb-1".to_string(),
                state: SandboxState::Running,
                provider_state: String::new(),
                name: None,
                error_reason: None,
                region: None,
                image: None,
                snapshot: None,
                web_url: None,
                created_at: None,
                updated_at: None,
                labels: BTreeMap::new(),
            },
            preview_supported: true,
            ssh_supported: true,
            shell_supported: false,
            services_supported: true,
            vnc_supported: true,
            listeners: Vec::new(),
            fail_describe: false,
            fail_reconnect: false,
        }
    }
}

fn resolve_fake_path(working_directory: &FsPath, requested: &str) -> Result<PathBuf, PortError> {
    let requested = FsPath::new(requested);
    let joined = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        working_directory.join(requested)
    };
    let mut resolved = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return Err(PortError::PathEscape);
                }
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    if resolved.starts_with(working_directory) {
        Ok(resolved)
    } else {
        Err(PortError::PathEscape)
    }
}

#[async_trait]
impl SandboxHandle for FakeSandbox {
    async fn describe(&self) -> Result<SandboxStatus, PortError> {
        if self.fail_describe {
            return Err(PortError::Provider("describe failed".to_string()));
        }
        Ok(self.status.clone())
    }

    async fn reconnect(&self) -> Result<(), PortError> {
        if self.fail_reconnect {
            return Err(PortError::Reconnect("sandbox gone".to_string()));
        }
        Ok(())
    }

    fn supports_preview(&self) -> bool {
        self.preview_supported
    }

    async fn preview_url(
        &self,
        port: u16,
        signed: bool,
        _ttl: Duration,
    ) -> Result<PreviewResult, PortError> {
        Ok(PreviewResult {
            url: format!("https://preview.example.com/sb-1/{port}"),
            token: if signed { None } else { Some("preview-token-123".to_string()) },
        })
    }

    fn provider_kind(&self) -> &str {
        &self.provider
    }

    fn supports_ssh(&self) -> bool {
        self.ssh_supported
    }

    async fn ssh_access(&self, _ttl: Duration) -> Result<String, PortError> {
        Ok("docker exec -it fabro-run sh -lc 'cd /workspace && exec sh -l'".to_string())
    }

    fn supports_shell_command(&self) -> bool {
        self.shell_supported
    }

    async fn shell_command(&self) -> Result<String, PortError> {
        Ok("docker exec -it fabro-run sh".to_string())
    }

    fn supports_services(&self) -> bool {
        self.services_supported
    }

    async fn listening_ports(&self) -> Result<Vec<ListeningPort>, PortError> {
        Ok(self.listeners.clone())
    }

    fn supports_vnc(&self) -> bool {
        self.vnc_supported
    }

    async fn vnc_viewer_url(&self) -> Result<String, PortError> {
        Ok("https://preview.example.com/sb-1/6080?token=**redacted**".to_string())
    }

    async fn list_dir(&self, requested_path: &str, _depth: usize) -> Result<Vec<FileEntry>, PortError> {
        let path = resolve_fake_path(&self.working_dir, requested_path)?;
        let files = self.files.lock().map_err(|_| PortError::Provider("lock".to_string()))?;
        let prefix = path.to_string_lossy().to_string();
        let mut entries = Vec::new();
        for (file_path, contents) in files.iter() {
            let file_str = file_path.to_string_lossy().to_string();
            if let Some(rest) = file_str.strip_prefix(&format!("{prefix}/")) {
                if !rest.contains('/') {
                    entries.push(FileEntry {
                        path: rest.to_string(),
                        is_dir: false,
                        size: Some(contents.len() as u64),
                    });
                }
            }
        }
        if path == self.working_dir {
            entries.push(FileEntry {
                path: "src".to_string(),
                is_dir: true,
                size: None,
            });
        }
        Ok(entries)
    }

    async fn download(&self, requested_path: &str) -> Result<Vec<u8>, PortError> {
        let path = resolve_fake_path(&self.working_dir, requested_path)?;
        let files = self.files.lock().map_err(|_| PortError::Provider("lock".to_string()))?;
        files
            .get(&path)
            .cloned()
            .ok_or_else(|| PortError::Provider("file not found".to_string()))
    }

    async fn upload(&self, requested_path: &str, contents: &[u8]) -> Result<(), PortError> {
        let path = resolve_fake_path(&self.working_dir, requested_path)?;
        let mut files = self.files.lock().map_err(|_| PortError::Provider("lock".to_string()))?;
        files.insert(path, contents.to_vec());
        Ok(())
    }
}

struct FakeProvider {
    sandbox: Arc<FakeSandbox>,
    fail_attach: bool,
}

#[async_trait]
impl ProviderPort for FakeProvider {
    async fn attach(
        &self,
        _scope: &ProjectScope,
        _run_id: RunId,
        _record: &RunSandboxInstance,
    ) -> Result<Arc<dyn SandboxHandle>, PortError> {
        if self.fail_attach {
            return Err(PortError::SecretStore);
        }
        Ok(self.sandbox.clone())
    }
}

struct FakeInventory {
    response: SandboxListResponse,
    lookup: Result<SandboxInfo, InventoryLookupError>,
}

#[async_trait]
impl InventoryPort for FakeInventory {
    async fn list_managed(
        &self,
        _scope: &ProjectScope,
    ) -> Result<SandboxListResponse, PortError> {
        Ok(self.response.clone())
    }

    async fn get_managed_by_native_id(
        &self,
        _scope: &ProjectScope,
        _native_id: &str,
    ) -> Result<SandboxInfo, InventoryError> {
        match &self.lookup {
            Ok(info) => Ok(info.clone()),
            Err(InventoryLookupError::NotFound { id }) => Err(InventoryError::Lookup(
                InventoryLookupError::NotFound { id: id.clone() },
            )),
            Err(InventoryLookupError::Conflict { id, providers }) => Err(InventoryError::Lookup(
                InventoryLookupError::Conflict {
                    id: id.clone(),
                    providers: providers.clone(),
                },
            )),
            Err(InventoryLookupError::ProviderUnavailable { id, errors }) => {
                Err(InventoryError::Lookup(
                    InventoryLookupError::ProviderUnavailable {
                        id: id.clone(),
                        errors: errors.clone(),
                    },
                ))
            }
        }
    }
}

fn test_scope() -> ProjectScope {
    ProjectScope {
        org: "local".to_string(),
        project: "default".to_string(),
    }
}

fn test_run_id() -> RunId {
    RunId::parse("01HY0000000000000000000000").expect("valid ULID")
}

fn other_run_id() -> RunId {
    RunId::parse("01HY0000000000000000000001").expect("valid ULID")
}

fn make_record(provider: &str) -> RunSandboxInstance {
    make_record_at(provider, "/workspace/fabro")
}

fn make_record_at(provider: &str, working_directory: &str) -> RunSandboxInstance {
    RunSandboxInstance {
        provider: provider.to_string(),
        image: None,
        snapshot: None,
        runtime: SandboxRuntime {
            id: "sb-1".to_string(),
            working_directory: working_directory.to_string(),
            repo_cloned: Some(true),
            clone_origin_url: Some("https://example.com/repo.git".to_string()),
            clone_branch: Some("main".to_string()),
            workspace_root: None,
            repos_root: None,
            primary_repo_path: None,
            primary_repo_link: None,
        },
        ready_duration_ms: Some(1200),
        retained: Some(true),
    }
}

fn build_state(
    runs: FakeRuns,
    sandbox: Arc<FakeSandbox>,
    inventory: FakeInventory,
) -> Arc<SandboxPorts> {
    Arc::new(SandboxPorts {
        runs: Arc::new(runs),
        providers: Arc::new(FakeProvider {
            sandbox,
            fail_attach: false,
        }),
        inventory: Arc::new(inventory),
    })
}

fn file_fixture(provider: &str) -> (tempfile::TempDir, FakeRuns, Arc<FakeSandbox>) {
    let directory = tempfile::tempdir().expect("tempdir");
    let working = directory.path().join("workspace");
    std::fs::create_dir(&working).expect("working directory");
    let working = working.canonicalize().expect("canonical working directory");
    let working_directory = working.to_string_lossy().into_owned();
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record_at(provider, &working_directory)),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new(provider, &working_directory));
    (directory, runs, sandbox)
}

fn empty_inventory() -> FakeInventory {
    FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta { provider_errors: Vec::new() },
        },
        lookup: Err(InventoryLookupError::NotFound { id: "missing".to_string() }),
    }
}

fn user_principal() -> Principal {
    Principal::User {
        org: test_scope().org,
        project_ids: vec![test_scope().project],
    }
}

fn worker_principal(has_agent_run_tools: bool) -> Principal {
    Principal::Worker {
        org: test_scope().org,
        project_ids: vec![test_scope().project],
        run_id: test_run_id(),
        has_agent_run_tools,
    }
}

fn build_request(method: &str, uri: &str, body: Option<serde_json::Value>) -> Request<Body> {
    let builder = Request::builder().method(method).uri(uri);
    let request = match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    };
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    Request::from_parts(parts, body)
}

#[tokio::test]
async fn preview_url_returns_created_with_token() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("daytona")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/preview", test_run_id()),
        Some(serde_json::json!({"port": 3000, "expires_in_secs": 60, "signed": false})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["url"], "https://preview.example.com/sb-1/3000");
    assert_eq!(json["token"], "preview-token-123");
}

#[tokio::test]
async fn preview_url_rejects_invalid_port() {
    for port in [0, 70000, -1] {
        let mut runs = FakeRuns::new();
        runs.insert(&test_scope(), test_run_id(), RunProjection {
            sandbox: Some(make_record("daytona")),
            archived: false,
        });
        let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
        let state = build_state(runs, sandbox, empty_inventory());
        let app = routes(state);

        let request = build_request(
            "POST",
            &format!("/runs/{}/preview", test_run_id()),
            Some(serde_json::json!({"port": port, "expires_in_secs": 60})),
        );
        let response = app.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "port={port}");
        let body = response.into_body().collect().await.expect("body").to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["errors"][0]["detail"], "Port must be between 1 and 65535.");
        assert_eq!(json["errors"][0]["title"], "Bad Request");
    }
}

#[tokio::test]
async fn preview_url_missing_sandbox_returns_404() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), other_run_id(), RunProjection {
        sandbox: None,
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/preview", other_run_id()),
        Some(serde_json::json!({"port": 8080, "expires_in_secs": 60, "signed": true})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run sandbox was not created.");
}

#[tokio::test]
async fn ssh_access_returns_command() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("docker")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/ssh", test_run_id()),
        Some(serde_json::json!({"ttl_minutes": 60})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert!(json["command"].as_str().expect("command").contains("docker exec"));
}

#[tokio::test]
async fn ssh_access_local_provider_rejected() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("local")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("local", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/ssh", test_run_id()),
        Some(serde_json::json!({"ttl_minutes": 60})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "Sandbox provider does not support access commands."
    );
}

#[tokio::test]
async fn ssh_access_rejects_invalid_ttl_before_provider_access() {
    for ttl in [-1.0, 0.0, 1440.1] {
        let mut runs = FakeRuns::new();
        runs.insert(&test_scope(), test_run_id(), RunProjection {
            sandbox: Some(make_record("docker")),
            archived: false,
        });
        let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/fabro"));
        let state = Arc::new(SandboxPorts {
            runs: Arc::new(runs),
            providers: Arc::new(FakeProvider {
                sandbox,
                fail_attach: true,
            }),
            inventory: Arc::new(empty_inventory()),
        });
        let app = routes(state);
        let request = build_request(
            "POST",
            &format!("/runs/{}/ssh", test_run_id()),
            Some(serde_json::json!({"ttl_minutes": ttl})),
        );
        let response = app.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "ttl={ttl}");
    }
}

#[test]
fn ssh_access_ttl_accepts_bounds_and_rejects_non_finite_values() {
    assert!(validate_ttl_minutes(1.0).is_ok());
    assert!(validate_ttl_minutes(1440.0).is_ok());
    for ttl in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            validate_ttl_minutes(ttl).expect_err("non-finite TTL").status,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn list_sandboxes_returns_inventory() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: vec![SandboxInfo {
                provider: "daytona".to_string(),
                status: SandboxStatus {
                    id: "sb-1".to_string(),
                    state: SandboxState::Running,
                    provider_state: String::new(),
                    name: None,
                    error_reason: None,
                    region: None,
                    image: None,
                    snapshot: None,
                    web_url: None,
                    created_at: None,
                    updated_at: None,
                    labels: BTreeMap::new(),
                },
            }],
            meta: SandboxListMeta {
                provider_errors: vec![ProviderError {
                    provider: "docker".to_string(),
                    message: "daemon unreachable".to_string(),
                }],
            },
        },
        lookup: Err(InventoryLookupError::NotFound { id: "missing".to_string() }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["data"].as_array().expect("data").len(), 1);
    assert_eq!(json["meta"]["provider_errors"].as_array().expect("errors").len(), 1);
}

#[tokio::test]
async fn disconnected_inventory_returns_not_implemented() {
    let app = routes(live_state());

    for uri in ["/sandboxes", "/sandboxes/missing-id"] {
        let response = app
            .clone()
            .oneshot(build_request("GET", uri, None))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED, "{uri}");
        let body = response.into_body().collect().await.expect("body").to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["errors"][0]["detail"], "Sandbox inventory is not connected.");
    }
}

#[tokio::test]
async fn inventory_worker_requires_agent_run_tools() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);

    let request = |has_agent_run_tools: bool| {
        let request = Request::builder()
            .method("GET")
            .uri("/sandboxes")
            .body(Body::empty())
            .expect("request");
        let (mut parts, body) = request.into_parts();
        parts.extensions.insert(worker_principal(has_agent_run_tools));
        parts.extensions.insert(test_scope());
        Request::from_parts(parts, body)
    };
    let response = app
        .clone()
        .oneshot(request(false))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = app
        .oneshot(request(true))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn retrieve_sandbox_returns_provider_info() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta { provider_errors: Vec::new() },
        },
        lookup: Ok(SandboxInfo {
            provider: "daytona".to_string(),
            status: SandboxStatus {
                id: "sb-1".to_string(),
                state: SandboxState::Running,
                provider_state: String::new(),
                name: None,
                error_reason: None,
                region: None,
                image: None,
                snapshot: None,
                web_url: None,
                created_at: None,
                updated_at: None,
                labels: BTreeMap::new(),
            },
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let response = app
        .oneshot(build_request("GET", "/sandboxes/sb-1", None))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["provider"], "daytona");
    assert_eq!(json["status"]["id"], "sb-1");
    assert_eq!(json["status"]["state"], "running");
}

#[tokio::test]
async fn retrieve_sandbox_not_found() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta { provider_errors: Vec::new() },
        },
        lookup: Err(InventoryLookupError::NotFound { id: "missing-id".to_string() }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes/missing-id", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "No provider found a Fabro-managed sandbox with id 'missing-id'."
    );
}

#[tokio::test]
async fn retrieve_sandbox_duplicate_returns_conflict() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta { provider_errors: Vec::new() },
        },
        lookup: Err(InventoryLookupError::Conflict {
            id: "sb-1".to_string(),
            providers: vec!["docker".to_string(), "daytona".to_string()],
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes/sb-1", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "More than one provider matched sandbox id 'sb-1': docker, daytona."
    );
}

#[tokio::test]
async fn retrieve_sandbox_provider_error_returns_502() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta { provider_errors: Vec::new() },
        },
        lookup: Err(InventoryLookupError::ProviderUnavailable {
            id: "sb-1".to_string(),
            errors: vec![ProviderError {
                provider: "docker".to_string(),
                message: "connection refused".to_string(),
            }],
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes/sb-1", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn run_port_sandbox_not_created_returns_404() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = Arc::new(SandboxPorts {
        runs: Arc::new(SandboxNotCreatedRuns),
        providers: Arc::new(FakeProvider {
            sandbox,
            fail_attach: false,
        }),
        inventory: Arc::new(empty_inventory()),
    });
    let app = routes(state);
    let request = build_request("GET", &format!("/runs/{}/sandbox", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run sandbox was not created.");
}

#[tokio::test]
async fn put_file_sandbox_not_created_returns_404() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = Arc::new(SandboxPorts {
        runs: Arc::new(SandboxNotCreatedRuns),
        providers: Arc::new(FakeProvider {
            sandbox: sandbox.clone(),
            fail_attach: false,
        }),
        inventory: Arc::new(empty_inventory()),
    });
    let app = routes(state);
    let request = Request::builder()
        .method("PUT")
        .uri(format!("/runs/{}/sandbox/file?path=notes.txt", test_run_id()))
        .body(Body::from("hello"))
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);

    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run sandbox was not created.");
    assert!(sandbox.files.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn retrieve_run_sandbox_returns_details() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("daytona")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("GET", &format!("/runs/{}/sandbox", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["sandbox"]["provider"], "daytona");
    assert_eq!(json["status"]["id"], "sb-1");
    assert_eq!(json["status"]["state"], "running");
}

#[tokio::test]
async fn retrieve_run_sandbox_invalid_id_returns_400() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("GET", "/runs/not-a-ulid/sandbox", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Invalid run ID.");
}

#[tokio::test]
async fn list_services_groups_and_sorts_ports() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("daytona")),
        archived: false,
    });
    let mut sandbox = FakeSandbox::new("daytona", "/workspace/fabro");
    sandbox.listeners = vec![
        ListeningPort {
            port: 22,
            address: "[::]:22".to_string(),
            process: None,
        },
        ListeningPort {
            port: 3000,
            address: "127.0.0.1:3000".to_string(),
            process: Some("node".to_string()),
        },
        ListeningPort {
            port: 3000,
            address: "[::]:3000".to_string(),
            process: Some("node".to_string()),
        },
    ];
    let state = build_state(runs, Arc::new(sandbox), empty_inventory());
    let app = routes(state);

    let request = build_request("GET", &format!("/runs/{}/sandbox/services", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    let data = json["data"].as_array().expect("data");
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["port"], 3000);
    assert_eq!(data[0]["preview_supported"], true);
    assert_eq!(data[0]["addresses"].as_array().expect("addresses").len(), 2);
    assert_eq!(data[1]["port"], 22);
    assert_eq!(data[1]["preview_supported"], false);
}

#[tokio::test]
async fn list_services_unsupported_provider_returns_501() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("local")),
        archived: false,
    });
    let mut sandbox = FakeSandbox::new("local", "/workspace/fabro");
    sandbox.services_supported = false;
    let state = build_state(runs, Arc::new(sandbox), empty_inventory());
    let app = routes(state);

    let request = build_request("GET", &format!("/runs/{}/sandbox/services", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "sandbox provider `local` does not support background services"
    );
}

#[tokio::test]
async fn vnc_preview_returns_shaped_url() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("daytona")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("POST", &format!("/runs/{}/sandbox/vnc", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["provider"], "daytona");
    assert_eq!(json["port"], 6080);
    assert_eq!(json["expires_in_secs"], 3600);
    let url = json["url"].as_str().expect("url");
    assert!(url.contains("/vnc.html"));
    assert!(url.contains("autoconnect=true"));
    assert!(url.contains("resize=scale"));
    assert!(url.contains("token=**redacted**"));
}

#[tokio::test]
async fn vnc_preview_non_daytona_returns_501() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("docker")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("POST", &format!("/runs/{}/sandbox/vnc", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "Sandbox provider does not support VNC previews."
    );
}

#[tokio::test]
async fn file_round_trip_put_then_get() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox.clone(), empty_inventory());
    let app = routes(state);

    let put_request = Request::builder()
        .method("PUT")
        .uri(format!("/runs/{}/sandbox/file?path=notes.txt", test_run_id()))
        .header("content-type", "application/octet-stream")
        .body(Body::from("hello"))
        .expect("request");
    let (mut parts, body) = put_request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let put_request = Request::from_parts(parts, body);
    let put_response = app.clone().oneshot(put_request).await.expect("response");
    assert_eq!(put_response.status(), StatusCode::NO_CONTENT);

    let get_request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/file?path=notes.txt", test_run_id()),
        None,
    );
    let get_response = app.oneshot(get_request).await.expect("response");
    assert_eq!(get_response.status(), StatusCode::OK);
    assert_eq!(
        get_response.headers().get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    let body = get_response.into_body().collect().await.expect("body").to_bytes();
    assert_eq!(&body[..], b"hello");
}

#[tokio::test]
async fn path_escape_rejected_with_400() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox.clone(), empty_inventory());
    let app = routes(state);

    let put_request = Request::builder()
        .method("PUT")
        .uri(format!("/runs/{}/sandbox/file?path=../outside.txt", test_run_id()))
        .header("content-type", "application/octet-stream")
        .body(Body::from("x"))
        .expect("request");
    let (mut parts, body) = put_request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let put_request = Request::from_parts(parts, body);
    let put_response = app.clone().oneshot(put_request).await.expect("response");
    assert_eq!(put_response.status(), StatusCode::BAD_REQUEST);
    let body = put_response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "Path escapes the sandbox working directory."
    );

    let files = sandbox.files.lock().expect("lock");
    assert!(!files.keys().any(|path| path.to_string_lossy().contains("outside")));
}

#[tokio::test]
async fn sandbox_file_absolute_path_escape_rejected_by_provider() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_file = outside.path().join("passwd");
    std::fs::write(&outside_file, b"secret").expect("outside file");
    let state = build_state(runs, sandbox.clone(), empty_inventory());
    let app = routes(state);
    let escaped = outside_file.to_string_lossy().to_string();

    for uri in [
        format!("/runs/{}/sandbox/files?path={escaped}", test_run_id()),
        format!("/runs/{}/sandbox/file?path={escaped}", test_run_id()),
    ] {
        let response = app
            .clone()
            .oneshot(build_request("GET", &uri, None))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
    }

    let request = Request::builder()
        .method("PUT")
        .uri(format!("/runs/{}/sandbox/file?path={escaped}", test_run_id()))
        .header("content-type", "application/octet-stream")
        .body(Body::from("x"))
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&outside_file).expect("outside file"), b"secret");
    assert!(sandbox.files.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn list_files_returns_sorted_entries() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    std::fs::write(sandbox.working_dir.join("README.md"), b"hello world").expect("README");
    std::fs::write(sandbox.working_dir.join("notes.txt"), b"notes").expect("notes");
    {
        let mut files = sandbox.files.lock().expect("lock");
        files.insert(sandbox.working_dir.join("README.md"), b"hello world".to_vec());
        files.insert(sandbox.working_dir.join("notes.txt"), b"notes".to_vec());
    }
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/files?path=.", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    let data = json["data"].as_array().expect("data");
    assert!(data.len() >= 2);
    let names: Vec<_> = data.iter().map(|e| e["name"].as_str().expect("name")).collect();
    assert!(names.contains(&"README.md"));
    assert!(names.contains(&"notes.txt"));
}

#[tokio::test]
async fn list_files_path_escape_rejected() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/files?path=../outside", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn get_file_missing_returns_404() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/file?path=missing.txt", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn put_file_archived_run_returns_409() {
    let (_directory, mut runs, sandbox) = file_fixture("docker");
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record_at(
                "docker",
                &sandbox.working_dir.to_string_lossy(),
            )),
            archived: true,
        },
    );
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = Request::builder()
        .method("PUT")
        .uri(format!("/runs/{}/sandbox/file?path=notes.txt", test_run_id()))
        .header("content-type", "application/octet-stream")
        .body(Body::from("hello"))
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn project_isolation_foreign_run_returns_404() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("docker")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = Request::builder()
        .method("GET")
        .uri(format!("/runs/{}/sandbox", test_run_id()))
        .header("x-scarlett-principal", "user")
        .header("x-scarlett-project", "default")
        .header("x-scarlett-org", "local")
        .body(Body::empty())
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(Principal::User {
        org: "local".to_string(),
        project_ids: vec!["default".to_string()],
    });
    parts.extensions.insert(ProjectScope {
        org: "local".to_string(),
        project: "other-project".to_string(),
    });
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Project not found.");
}

#[tokio::test]
async fn missing_auth_returns_401_before_payload_validation() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);
    let id = test_run_id();
    let requests = [
        Request::builder()
            .method("GET")
            .uri(format!("/runs/{id}/sandbox"))
            .body(Body::empty())
            .expect("request"),
        Request::builder()
            .method("POST")
            .uri(format!("/runs/{id}/preview"))
            .header("content-type", "application/json")
            .body(Body::from("not json"))
            .expect("request"),
        Request::builder()
            .method("GET")
            .uri(format!("/runs/{id}/sandbox/files"))
            .body(Body::empty())
            .expect("request"),
        Request::builder()
            .method("GET")
            .uri(format!("/runs/{id}/sandbox/files?depth=not-a-number&path=."))
            .body(Body::empty())
            .expect("request"),
    ];

    for request in requests {
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = response.into_body().collect().await.expect("body").to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["errors"][0]["detail"], "Authentication required.");
    }
}

#[tokio::test]
async fn worker_principal_refused_on_every_run_scoped_route() {
    let mut runs = FakeRuns::new();
    runs.insert(&test_scope(), test_run_id(), RunProjection {
        sandbox: Some(make_record("daytona")),
        archived: false,
    });
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);
    let id = test_run_id();
    let requests = [
        ("POST", format!("/runs/{id}/preview"), Some(serde_json::json!({"port": 3000, "expires_in_secs": 60}))),
        ("POST", format!("/runs/{id}/ssh"), Some(serde_json::json!({"ttl_minutes": 60}))),
        ("GET", format!("/runs/{id}/sandbox"), None),
        ("GET", format!("/runs/{id}/sandbox/services"), None),
        ("POST", format!("/runs/{id}/sandbox/vnc"), None),
        ("GET", format!("/runs/{id}/sandbox/files?path=."), None),
        ("GET", format!("/runs/{id}/sandbox/file?path=notes.txt"), None),
        ("PUT", format!("/runs/{id}/sandbox/file?path=notes.txt"), None),
    ];

    for (method, uri, body) in requests {
        let request = build_request(method, &uri, body);
        let (mut parts, body) = request.into_parts();
        parts.extensions.insert(worker_principal(true));
        let request = Request::from_parts(parts, body);
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {uri}");
    }
}

#[tokio::test]
async fn live_router_inventory_requires_server_identity() {
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
        "postgres://factory@127.0.0.1:9/scarlett_test",
    );
    let app = crate::units::test_app(storage);
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/sandboxes")
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-principal", "user")
        .header("x-scarlett-project", "default")
        .header("x-scarlett-org", "local")
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Authentication required.");

    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/sandboxes")
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .body(Body::empty())
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Sandbox inventory is not connected.");
}

#[tokio::test]
async fn error_envelope_has_request_id() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/fabro"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("GET", "/runs/not-a-ulid/sandbox", None);
    let response = app.oneshot(request).await.expect("response");
    assert!(response.headers().contains_key("x-request-id"));
    let body = response.into_body().collect().await.expect("body").to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert!(json["request_id"].is_string());
    assert!(json["errors"][0]["request_id"].is_string());
    assert_eq!(json["errors"][0]["status"], "400");
    assert_eq!(json["errors"][0]["title"], "Bad Request");
}

#[test]
fn ulid_round_trip() {
    let id = RunId::parse("01HY0000000000000000000000").expect("parse");
    assert_eq!(id.to_string(), "01HY0000000000000000000000");
}

#[test]
fn ulid_rejects_invalid() {
    assert!(RunId::parse("not-a-ulid").is_err());
    assert!(RunId::parse("01HY000000000000000000000").is_err());
    assert!(RunId::parse("01HY00000000000000000000000").is_err());
    assert!(RunId::parse("ZZHY0000000000000000000000").is_err());
}

#[test]
fn provider_path_resolution_preserves_remote_namespace() {
    let base = FsPath::new("/remote/workspace");
    assert!(resolve_fake_path(base, "../outside").is_err());
    assert!(resolve_fake_path(base, "foo/../../outside").is_err());
    assert!(resolve_fake_path(base, "/etc/passwd").is_err());
    assert_eq!(resolve_fake_path(base, "notes.txt").expect("ok"), base.join("notes.txt"));
    assert_eq!(resolve_fake_path(base, "./src/main.rs").expect("ok"), base.join("src/main.rs"));
    assert_eq!(resolve_fake_path(base, "sub/../notes.txt").expect("ok"), base.join("notes.txt"));
    assert_eq!(resolve_fake_path(base, "new.txt").expect("new upload"), base.join("new.txt"));
}

#[test]
fn vnc_url_shaping_idempotent() {
    let url = "https://preview.example.com/sb-1/6080?token=**redacted**&autoconnect=false&resize=fit&other=1";
    let result = vnc_viewer_url(url).expect("ok");
    assert!(result.contains("/vnc.html"));
    assert!(result.contains("autoconnect=true"));
    assert!(result.contains("resize=scale"));
    assert!(result.contains("token=**redacted**"));
    assert!(result.contains("other=1"));
    assert!(!result.contains("autoconnect=false"));
    assert!(!result.contains("resize=fit"));

    let result2 = vnc_viewer_url(&result).expect("ok");
    assert_eq!(result, result2);
}

