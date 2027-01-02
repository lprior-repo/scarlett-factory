#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId([u8; 16]);

impl RunId {
    pub fn parse(text: &str) -> Result<Self, ()> {
        if text.len() != 26 {
            return Err(());
        }
        let mut chars = text.chars();
        let first = chars.next().ok_or(())?;
        let first_digit = decode_crockford(first).ok_or(())?;
        if first_digit > 7 {
            return Err(());
        }
        let mut value: u128 = u128::from(first_digit);
        for ch in chars {
            let digit = decode_crockford(ch).ok_or(())?;
            value = (value << 5) | u128::from(digit);
        }
        Ok(Self(value.to_be_bytes()))
    }
}

fn decode_crockford(ch: char) -> Option<u8> {
    match ch {
        '0'..='9' => Some(ch as u8 - b'0'),
        'A'..='H' => Some(ch as u8 - b'A' + 10),
        'J'..='K' => Some(ch as u8 - b'J' + 18),
        'M'..='N' => Some(ch as u8 - b'M' + 20),
        'P'..='T' => Some(ch as u8 - b'P' + 22),
        'V'..='Z' => Some(ch as u8 - b'V' + 27),
        'a'..='h' => Some(ch as u8 - b'a' + 10),
        'j'..='k' => Some(ch as u8 - b'j' + 18),
        'm'..='n' => Some(ch as u8 - b'm' + 20),
        'p'..='t' => Some(ch as u8 - b'p' + 22),
        'v'..='z' => Some(ch as u8 - b'v' + 27),
        _ => None,
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let value = u128::from_be_bytes(self.0);
        let mut buf = [b'0'; 26];
        let mut remaining = value;
        for i in (0..26).rev() {
            buf[i] = ALPHABET[(remaining & 0x1F) as usize];
            remaining >>= 5;
        }
        f.write_str(std::str::from_utf8(&buf).map_err(|_| fmt::Error)?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    User {
        org: String,
        project_ids: Vec<String>,
    },
    Worker {
        org: String,
        project_ids: Vec<String>,
        run_id: RunId,
        has_agent_run_tools: bool,
    },
}

impl Principal {
    fn allows_scope(&self, scope: &ProjectScope) -> bool {
        let (org, project_ids) = match self {
            Self::User { org, project_ids }
            | Self::Worker {
                org, project_ids, ..
            } => (org, project_ids),
        };
        org == &scope.org && project_ids.contains(&scope.project)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    pub org: String,
    pub project: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxRuntime {
    pub id: String,
    pub working_directory: String,
    pub repo_cloned: Option<bool>,
    pub clone_origin_url: Option<String>,
    pub clone_branch: Option<String>,
    pub workspace_root: Option<String>,
    pub repos_root: Option<String>,
    pub primary_repo_path: Option<String>,
    pub primary_repo_link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSandboxInstance {
    pub provider: String,
    pub image: Option<String>,
    pub snapshot: Option<String>,
    pub runtime: SandboxRuntime,
    pub ready_duration_ms: Option<u64>,
    pub retained: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunProjection {
    pub sandbox: Option<RunSandboxInstance>,
    pub archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Creating,
    Starting,
    Running,
    Stopping,
    Stopped,
    Pausing,
    Paused,
    Resuming,
    Archiving,
    Archived,
    Restoring,
    Resizing,
    Forking,
    Snapshotting,
    Deleting,
    Deleted,
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxStatus {
    pub id: String,
    pub state: SandboxState,
    #[serde(default)]
    pub provider_state: String,
    pub name: Option<String>,
    pub error_reason: Option<String>,
    pub resources: Option<SandboxResources>,
    pub sandbox_kind: Option<SandboxKind>,
    pub region: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub image: Option<String>,
    pub snapshot: Option<String>,
    pub network: Option<SandboxNetworkPolicy>,
    pub workspace_ownership: Option<SandboxWorkspaceOwnership>,
    pub web_url: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxResources {
    pub cpu_cores: Option<i64>,
    pub memory_mb: Option<i64>,
    pub disk_mb: Option<i64>,
    pub gpus: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxKind {
    Container,
    VirtualMachine,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxWorkspaceOwnership {
    Designated,
    Managed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SandboxNetworkPolicy {
    Named(SandboxNetworkNamedPolicy),
    CidrAllowList {
        cidr_allow_list: SandboxCidrAllowList,
    },
    DomainAllowList {
        domain_allow_list: SandboxDomainAllowList,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxNetworkNamedPolicy {
    ProviderDefault,
    AllowAll,
    Block,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxCidrAllowList {
    pub cidrs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxDomainAllowList {
    pub domains: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxInfo {
    pub provider: String,
    pub status: SandboxStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderError {
    pub provider: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxListMeta {
    pub provider_errors: Vec<ProviderError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxListResponse {
    pub data: Vec<SandboxInfo>,
    pub meta: SandboxListMeta,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxDetails {
    pub sandbox: RunSandboxInstanceWire,
    pub status: SandboxStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunSandboxInstanceWire {
    pub provider: String,
    pub image: Option<String>,
    pub snapshot: Option<String>,
    pub runtime: SandboxRuntimeWire,
    pub ready_duration_ms: Option<u64>,
    pub retained: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxRuntimeWire {
    pub id: String,
    pub working_directory: String,
    pub repo_cloned: Option<bool>,
    pub clone_origin_url: Option<String>,
    pub clone_branch: Option<String>,
    pub workspace_root: Option<String>,
    pub repos_root: Option<String>,
    pub primary_repo_path: Option<String>,
    pub primary_repo_link: Option<String>,
}

impl From<&RunSandboxInstance> for RunSandboxInstanceWire {
    fn from(record: &RunSandboxInstance) -> Self {
        Self {
            provider: record.provider.clone(),
            image: record.image.clone(),
            snapshot: record.snapshot.clone(),
            runtime: SandboxRuntimeWire {
                id: record.runtime.id.clone(),
                working_directory: record.runtime.working_directory.clone(),
                repo_cloned: record.runtime.repo_cloned,
                clone_origin_url: record.runtime.clone_origin_url.clone(),
                clone_branch: record.runtime.clone_branch.clone(),
                workspace_root: record.runtime.workspace_root.clone(),
                repos_root: record.runtime.repos_root.clone(),
                primary_repo_path: record.runtime.primary_repo_path.clone(),
                primary_repo_link: record.runtime.primary_repo_link.clone(),
            },
            ready_duration_ms: record.ready_duration_ms,
            retained: record.retained,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxFileEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxFileListResponse {
    pub data: Vec<SandboxFileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListeningPort {
    pub port: u16,
    pub address: String,
    pub process: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxService {
    pub port: u16,
    pub addresses: Vec<String>,
    pub processes: Vec<String>,
    pub preview_supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxServiceListResponse {
    pub data: Vec<SandboxService>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewResult {
    pub url: String,
    pub token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PreviewUrlResponse {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SshAccessResponse {
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VncPreviewResponse {
    pub url: String,
    pub provider: String,
    pub port: u16,
    pub expires_in_secs: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum PortError {
    #[error("run not found")]
    RunNotFound,
    #[error("run sandbox was not created")]
    SandboxNotCreated,
    #[error("secret store operation failed")]
    SecretStore,
    #[error("provider error: {0}")]
    Provider(String),
    #[error("sandbox gone or inaccessible: {0}")]
    Reconnect(String),
    #[error("path escapes the sandbox working directory")]
    PathEscape,
    #[error("{0}")]
    NotConnected(&'static str),
}

#[async_trait]
pub trait RunPort: Send + Sync {
    async fn load_projection(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
    ) -> Result<RunProjection, PortError>;
}

#[async_trait]
pub trait SandboxHandle: Send + Sync {
    async fn describe(&self) -> Result<SandboxStatus, PortError>;
    async fn reconnect(&self) -> Result<(), PortError>;
    fn supports_preview(&self) -> bool;
    async fn preview_url(
        &self,
        port: u16,
        signed: bool,
        ttl: Duration,
    ) -> Result<PreviewResult, PortError>;
    fn provider_kind(&self) -> &str;
    fn supports_ssh(&self) -> bool;
    async fn ssh_access(&self, ttl: Duration) -> Result<String, PortError>;
    fn supports_shell_command(&self) -> bool;
    async fn shell_command(&self) -> Result<String, PortError>;
    fn supports_services(&self) -> bool;
    async fn listening_ports(&self) -> Result<Vec<ListeningPort>, PortError>;
    fn supports_vnc(&self) -> bool;
    async fn vnc_viewer_url(&self) -> Result<String, PortError>;
    async fn list_dir(
        &self,
        requested_path: &str,
        depth: usize,
    ) -> Result<Vec<FileEntry>, PortError>;
    async fn download(&self, requested_path: &str) -> Result<Vec<u8>, PortError>;
    async fn upload(&self, requested_path: &str, contents: &[u8]) -> Result<(), PortError>;
}

#[async_trait]
pub trait ProviderPort: Send + Sync {
    async fn attach(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
        record: &RunSandboxInstance,
    ) -> Result<Arc<dyn SandboxHandle>, PortError>;
}

#[async_trait]
pub trait InventoryPort: Send + Sync {
    async fn list_managed(&self, scope: &ProjectScope) -> Result<SandboxListResponse, PortError>;
    async fn get_managed_by_native_id(
        &self,
        scope: &ProjectScope,
        native_id: &str,
    ) -> Result<SandboxInfo, InventoryError>;
}

#[derive(Debug)]
pub enum InventoryError {
    Lookup(InventoryLookupError),
    Port(PortError),
}

#[derive(Debug)]
pub enum InventoryLookupError {
    NotFound {
        id: String,
    },
    Conflict {
        id: String,
        providers: Vec<String>,
    },
    ProviderUnavailable {
        id: String,
        errors: Vec<ProviderError>,
    },
}

#[derive(Clone)]
pub struct SandboxPorts {
    pub runs: Arc<dyn RunPort>,
    pub providers: Arc<dyn ProviderPort>,
    pub inventory: Arc<dyn InventoryPort>,
}
