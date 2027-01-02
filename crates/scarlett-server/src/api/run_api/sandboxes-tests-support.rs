struct FakeRuns {
    projections: BTreeMap<(String, String, String), RunProjection>,
}

impl FakeRuns {
    fn new() -> Self {
        Self {
            projections: BTreeMap::new(),
        }
    }

    fn insert(&mut self, scope: &ProjectScope, run_id: RunId, projection: RunProjection) {
        self.projections.insert(
            (
                scope.org_id().to_string(),
                scope.project_id().to_string(),
                run_id.to_string(),
            ),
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
            .get(&(
                scope.org_id().to_string(),
                scope.project_id().to_string(),
                run_id.to_string(),
            ))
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
    last_depth: std::sync::Mutex<Option<usize>>,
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
            last_depth: std::sync::Mutex::new(None),
            working_dir: PathBuf::from(working_dir),
            status: SandboxStatus {
                id: "sb-1".to_string(),
                state: SandboxState::Running,
                provider_state: String::new(),
                name: None,
                error_reason: None,
                resources: None,
                sandbox_kind: None,
                region: None,
                image: None,
                network: None,
                workspace_ownership: None,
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
            token: if signed {
                None
            } else {
                Some("preview-token-123".to_string())
            },
        })
    }

    fn provider_kind(&self) -> &str {
        &self.provider
    }

    fn supports_ssh(&self) -> bool {
        self.ssh_supported
    }

    async fn ssh_access(&self, _ttl: Duration) -> Result<String, PortError> {
        Ok("docker exec -it run-api-run sh -lc 'cd /workspace && exec sh -l'".to_string())
    }

    fn supports_shell_command(&self) -> bool {
        self.shell_supported
    }

    async fn shell_command(&self) -> Result<String, PortError> {
        Ok("docker exec -it run-api-run sh".to_string())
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

    async fn list_dir(
        &self,
        requested_path: &str,
        depth: usize,
    ) -> Result<Vec<FileEntry>, PortError> {
        let path = resolve_fake_path(&self.working_dir, requested_path)?;
        *self
            .last_depth
            .lock()
            .map_err(|_| PortError::Provider("lock".to_string()))? = Some(depth);
        let files = self
            .files
            .lock()
            .map_err(|_| PortError::Provider("lock".to_string()))?;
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
        let files = self
            .files
            .lock()
            .map_err(|_| PortError::Provider("lock".to_string()))?;
        files
            .get(&path)
            .cloned()
            .ok_or_else(|| PortError::Provider("file not found".to_string()))
    }

    async fn upload(&self, requested_path: &str, contents: &[u8]) -> Result<(), PortError> {
        let path = resolve_fake_path(&self.working_dir, requested_path)?;
        let mut files = self
            .files
            .lock()
            .map_err(|_| PortError::Provider("lock".to_string()))?;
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
    async fn list_managed(&self, _scope: &ProjectScope) -> Result<SandboxListResponse, PortError> {
        Ok(self.response.clone())
    }

    async fn get_managed_by_native_id(
        &self,
        _scope: &ProjectScope,
        _native_id: &str,
    ) -> Result<SandboxInfo, InventoryError> {
        match &self.lookup {
            Ok(info) => Ok(info.clone()),
            Err(InventoryLookupError::NotFound { id }) => {
                Err(InventoryError::Lookup(InventoryLookupError::NotFound {
                    id: id.clone(),
                }))
            }
            Err(InventoryLookupError::Conflict { id, providers }) => {
                Err(InventoryError::Lookup(InventoryLookupError::Conflict {
                    id: id.clone(),
                    providers: providers.clone(),
                }))
            }
            Err(InventoryLookupError::ProviderUnavailable { id, errors }) => Err(
                InventoryError::Lookup(InventoryLookupError::ProviderUnavailable {
                    id: id.clone(),
                    errors: errors.clone(),
                }),
            ),
        }
    }
}

fn test_project_id() -> uuid::Uuid {
    uuid::Uuid::from_u128(1)
}

fn test_scope() -> ProjectScope {
    ProjectScope::new("local", test_project_id())
}

fn test_run_id() -> RunId {
    RunId::parse("01HY0000000000000000000000").expect("valid ULID")
}

fn other_run_id() -> RunId {
    RunId::parse("01HY0000000000000000000001").expect("valid ULID")
}

fn make_record(provider: &str) -> RunSandboxInstance {
    make_record_at(provider, "/workspace/run_api")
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
            meta: SandboxListMeta {
                provider_errors: Vec::new(),
            },
        },
        lookup: Err(InventoryLookupError::NotFound {
            id: "missing".to_string(),
        }),
    }
}

fn user_principal() -> Principal {
    Principal::local(vec![test_project_id()], Some(test_project_id()))
}

fn worker_principal(has_agent_run_tools: bool) -> Principal {
    Principal::new(
        "local",
        "worker",
        vec![test_project_id()],
        Some(test_project_id()),
        crate::units::contract::PrincipalKind::Worker {
            credential_id: uuid::Uuid::from_u128(2),
            run_id: test_run_id().uuid(),
        },
    )
    .with_sandbox_inventory(has_agent_run_tools)
}

fn build_request(method: &str, uri: &str, body: Option<serde_json::Value>) -> Request<Body> {
    let builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri);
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
