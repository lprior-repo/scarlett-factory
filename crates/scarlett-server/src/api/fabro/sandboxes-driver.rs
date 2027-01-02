use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use sandbox_driver::{
    Sandbox, SandboxId, SandboxProvider, SandboxSpec, SandboxState as DriverState,
    SandboxStatus as DriverStatus, WorkspaceOwnership,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::fabro_sandboxes::{
    PortError, ProviderError, SandboxInfo, SandboxState, SandboxStatus, SandboxWorkspaceOwnership,
};
use crate::units::parity::ProjectScope;

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);
const DAYTONA_KEY: &str = "DAYTONA_API_KEY";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum RemoteProvider {
    Docker,
    Daytona,
}

impl RemoteProvider {
    pub(crate) const ALL: [Self; 2] = [Self::Docker, Self::Daytona];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Daytona => "daytona",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "docker" => Some(Self::Docker),
            "daytona" => Some(Self::Daytona),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RemoteRecord {
    pub provider: RemoteProvider,
    pub native_id: String,
    pub org_id: String,
    pub project_id: Uuid,
    pub run_id: Uuid,
    pub working_directory: String,
    pub image: Option<String>,
    pub snapshot: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RecordError {
    Database,
    Invalid,
}

#[async_trait]
trait RemoteRecordStore: Send + Sync {
    async fn insert(&self, record: &RemoteRecord) -> Result<(), RecordError>;
    async fn list_page(
        &self,
        scope: &ProjectScope,
        after: Option<(String, String)>,
    ) -> Result<Vec<RemoteRecord>, RecordError>;
    async fn list_for_run(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
    ) -> Result<Vec<RemoteRecord>, RecordError>;
    async fn find(
        &self,
        scope: &ProjectScope,
        native_id: &str,
    ) -> Result<Vec<RemoteRecord>, RecordError>;
}

#[derive(Clone)]
struct PgRemoteRecords {
    pool: PgPool,
}

fn decode_record(row: &sqlx::postgres::PgRow) -> Result<RemoteRecord, RecordError> {
    let provider: String = row.try_get("provider").map_err(|_| RecordError::Invalid)?;
    Ok(RemoteRecord {
        provider: RemoteProvider::parse(&provider).ok_or(RecordError::Invalid)?,
        native_id: row.try_get("native_id").map_err(|_| RecordError::Invalid)?,
        org_id: row.try_get("org_id").map_err(|_| RecordError::Invalid)?,
        project_id: row
            .try_get("project_id")
            .map_err(|_| RecordError::Invalid)?,
        run_id: row.try_get("run_id").map_err(|_| RecordError::Invalid)?,
        working_directory: row
            .try_get("working_directory")
            .map_err(|_| RecordError::Invalid)?,
        image: row.try_get("image").map_err(|_| RecordError::Invalid)?,
        snapshot: row.try_get("snapshot").map_err(|_| RecordError::Invalid)?,
    })
}

#[async_trait]
impl RemoteRecordStore for PgRemoteRecords {
    async fn insert(&self, record: &RemoteRecord) -> Result<(), RecordError> {
        sqlx::query(
            "INSERT INTO public.scarlett_remote_sandboxes
             (provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(record.provider.as_str())
        .bind(&record.native_id)
        .bind(&record.org_id)
        .bind(record.project_id)
        .bind(record.run_id)
        .bind(&record.working_directory)
        .bind(&record.image)
        .bind(&record.snapshot)
        .execute(&self.pool)
        .await
        .map_err(|_| RecordError::Database)?;
        Ok(())
    }

    async fn list_page(
        &self,
        scope: &ProjectScope,
        after: Option<(String, String)>,
    ) -> Result<Vec<RemoteRecord>, RecordError> {
        let rows = match after {
            Some((provider, native_id)) => sqlx::query(
                "SELECT provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot
                 FROM public.scarlett_remote_sandboxes
                 WHERE org_id=$1 AND project_id=$2 AND deleted_at IS NULL AND delete_requested_at IS NULL
                   AND (provider,native_id)>($3,$4)
                 ORDER BY provider,native_id LIMIT 1024",
            )
            .bind(scope.org_id())
            .bind(scope.project_id())
            .bind(provider)
            .bind(native_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|_| RecordError::Database)?,
            None => sqlx::query(
                "SELECT provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot
                 FROM public.scarlett_remote_sandboxes
                 WHERE org_id=$1 AND project_id=$2 AND deleted_at IS NULL AND delete_requested_at IS NULL
                 ORDER BY provider,native_id LIMIT 1024",
            )
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_all(&self.pool)
            .await
            .map_err(|_| RecordError::Database)?,
        };
        rows.iter().map(decode_record).collect()
    }

    async fn list_for_run(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
    ) -> Result<Vec<RemoteRecord>, RecordError> {
        let rows = sqlx::query(
            "SELECT provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot
             FROM public.scarlett_remote_sandboxes
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND deleted_at IS NULL AND delete_requested_at IS NULL
            ORDER BY created_at,native_id LIMIT 2",
        )
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| RecordError::Database)?;
        rows.iter().map(decode_record).collect()
    }

    async fn find(
        &self,
        scope: &ProjectScope,
        native_id: &str,
    ) -> Result<Vec<RemoteRecord>, RecordError> {
        let rows = sqlx::query(
            "SELECT provider,native_id,org_id,project_id,run_id,working_directory,image,snapshot
             FROM public.scarlett_remote_sandboxes
             WHERE org_id=$1 AND project_id=$2 AND native_id=$3 AND deleted_at IS NULL AND delete_requested_at IS NULL
             ORDER BY provider LIMIT 3",
        )
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(native_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| RecordError::Database)?;
        rows.iter().map(decode_record).collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClientError {
    NotFound,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CreatedSandbox {
    native_id: String,
    working_directory: String,
}

#[async_trait]
trait ProviderClient: Send + Sync {
    async fn create(&self, spec: &SandboxSpec) -> Result<CreatedSandbox, ClientError>;
    async fn attach(&self, native_id: &str) -> Result<Arc<dyn Sandbox>, ClientError>;
    async fn describe(&self, native_id: &str) -> Result<DriverStatus, ClientError>;
    async fn delete(&self, native_id: &str) -> Result<(), ClientError>;
}

struct DriverClient {
    provider: Arc<dyn SandboxProvider>,
}

#[async_trait]
impl ProviderClient for DriverClient {
    async fn create(&self, spec: &SandboxSpec) -> Result<CreatedSandbox, ClientError> {
        let sandbox = tokio::time::timeout(PROVIDER_TIMEOUT, self.provider.create(spec, None))
            .await
            .map_err(|_| ClientError::Unavailable)?
            .map_err(client_error)?;
        Ok(CreatedSandbox {
            native_id: sandbox.id().as_str().to_string(),
            working_directory: sandbox.working_directory().to_string(),
        })
    }

    async fn attach(&self, native_id: &str) -> Result<Arc<dyn Sandbox>, ClientError> {
        let id = SandboxId::try_new(native_id).map_err(|_| ClientError::NotFound)?;
        tokio::time::timeout(PROVIDER_TIMEOUT, self.provider.attach(&id, None))
            .await
            .map_err(|_| ClientError::Unavailable)?
            .map_err(client_error)
    }

    async fn describe(&self, native_id: &str) -> Result<DriverStatus, ClientError> {
        let sandbox = self.attach(native_id).await?;
        tokio::time::timeout(PROVIDER_TIMEOUT, sandbox.describe())
            .await
            .map_err(|_| ClientError::Unavailable)?
            .map_err(client_error)
    }

    async fn delete(&self, native_id: &str) -> Result<(), ClientError> {
        let id = SandboxId::try_new(native_id).map_err(|_| ClientError::NotFound)?;
        tokio::time::timeout(PROVIDER_TIMEOUT, self.provider.delete(&id, None))
            .await
            .map_err(|_| ClientError::Unavailable)?
            .map_err(client_error)
    }
}

#[async_trait]
trait ProviderConnector: Send + Sync {
    async fn connect(
        &self,
        scope: &ProjectScope,
        provider: RemoteProvider,
    ) -> Result<Option<Arc<dyn ProviderClient>>, PortError>;
}

#[derive(Clone)]
pub(crate) struct DriverProviders {
    pool: PgPool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CreateError {
    Provider,
    Record,
    Cleanup,
}

impl DriverProviders {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    fn records(&self) -> PgRemoteRecords {
        PgRemoteRecords {
            pool: self.pool.clone(),
        }
    }

    pub(crate) async fn create_recorded(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        provider: RemoteProvider,
        spec: &SandboxSpec,
    ) -> Result<RemoteRecord, CreateError> {
        create_recorded(self, &self.records(), scope, run_id, provider, spec).await
    }

    pub(crate) async fn attach(
        &self,
        scope: &ProjectScope,
        record: &RemoteRecord,
    ) -> Result<Arc<dyn Sandbox>, PortError> {
        let client = self
            .connect(scope, record.provider)
            .await?
            .ok_or_else(|| unavailable(record.provider))?;
        client
            .attach(&record.native_id)
            .await
            .map_err(|error| match error {
                ClientError::NotFound => {
                    PortError::Reconnect("sandbox is no longer available".into())
                }
                ClientError::Unavailable => unavailable(record.provider),
            })
    }

    pub(crate) async fn delete(
        &self,
        scope: &ProjectScope,
        record: &RemoteRecord,
    ) -> Result<(), PortError> {
        let client = self
            .connect(scope, record.provider)
            .await?
            .ok_or_else(|| unavailable(record.provider))?;
        match client.delete(&record.native_id).await {
            Ok(()) | Err(ClientError::NotFound) => Ok(()),
            Err(ClientError::Unavailable) => Err(unavailable(record.provider)),
        }
    }

    pub(crate) async fn list_managed(
        &self,
        scope: &ProjectScope,
    ) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
        let mut data = Vec::new();
        let mut errors = Vec::new();
        let mut after = None;
        loop {
            let (page, page_errors, next) =
                list_managed_page(self, &self.records(), scope, after).await;
            data.extend(page);
            errors.extend(page_errors);
            match next {
                Some(cursor) if Some(&cursor) != after.as_ref() => after = Some(cursor),
                _ => break,
            }
        }
        (data, errors)
    }

    pub(crate) async fn lookup_managed(
        &self,
        scope: &ProjectScope,
        native_id: &str,
    ) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
        lookup_managed(self, &self.records(), scope, native_id).await
    }

    pub(crate) async fn active_record(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
    ) -> Result<Option<RemoteRecord>, PortError> {
        let mut records = self
            .records()
            .list_for_run(scope, run_id)
            .await
            .map_err(|_| PortError::Provider("sandbox record query failed".into()))?;
        if records.len() > 1 {
            return Err(PortError::Provider(
                "run has multiple active remote sandboxes".into(),
            ));
        }
        Ok(records.pop())
    }
}

#[async_trait]
impl ProviderConnector for DriverProviders {
    async fn connect(
        &self,
        scope: &ProjectScope,
        provider: RemoteProvider,
    ) -> Result<Option<Arc<dyn ProviderClient>>, PortError> {
        match provider {
            RemoteProvider::Docker => {
                let provider = sandbox_driver_docker::DockerProvider::connect_unverified()
                    .map_err(|_| unavailable(provider))?;
                Ok(Some(Arc::new(DriverClient {
                    provider: Arc::new(provider),
                })))
            }
            RemoteProvider::Daytona => self.connect_daytona(scope).await,
        }
    }
}

impl DriverProviders {
    async fn connect_daytona(
        &self,
        scope: &ProjectScope,
    ) -> Result<Option<Arc<dyn ProviderClient>>, PortError> {
        let Some(raw) = crate::launch_environment::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY") else {
            return Ok(None);
        };
        let store =
            scarlett_runtime::api_vault::VaultStore::from_config_key(self.pool.clone(), &raw)
                .map_err(|_| PortError::SecretStore)?;
        let vault_scope = scarlett_runtime::api_vault::VaultScope::new(
            scope.org_id(),
            scope.project_id().to_string(),
        )
        .map_err(|_| PortError::SecretStore)?;
        let secret = tokio::time::timeout(
            PROVIDER_TIMEOUT,
            store.secret_value(&vault_scope, DAYTONA_KEY),
        )
        .await
        .map_err(|_| PortError::SecretStore)?
        .map_err(|_| PortError::SecretStore)?;
        let Some(secret) = secret else {
            return Ok(None);
        };
        let mut config = sandbox_driver_daytona::DaytonaConfig::default();
        config.api_key = Some(secret);
        config.api_url = crate::launch_environment::var("DAYTONA_API_URL");
        let provider = tokio::time::timeout(
            PROVIDER_TIMEOUT,
            sandbox_driver_daytona::DaytonaProvider::connect_explicit(config),
        )
        .await
        .map_err(|_| unavailable(RemoteProvider::Daytona))?
        .map_err(|_| unavailable(RemoteProvider::Daytona))?;
        Ok(Some(Arc::new(DriverClient {
            provider: Arc::new(provider),
        })))
    }
}

async fn create_recorded<C: ProviderConnector, R: RemoteRecordStore>(
    connector: &C,
    records: &R,
    scope: &ProjectScope,
    run_id: Uuid,
    provider: RemoteProvider,
    spec: &SandboxSpec,
) -> Result<RemoteRecord, CreateError> {
    let client = connector
        .connect(scope, provider)
        .await
        .map_err(|_| CreateError::Provider)?
        .ok_or(CreateError::Provider)?;
    let mut spec = spec.clone();
    let sandbox = client
        .create(&spec)
        .await
        .map_err(|_| CreateError::Provider)?;
    let record = RemoteRecord {
        provider,
        native_id: sandbox.native_id,
        org_id: scope.org_id().to_string(),
        project_id: scope.project_id(),
        run_id,
        working_directory: sandbox.working_directory,
        image: None,
        snapshot: None,
    };
    if records.insert(&record).await.is_err() {
        return match client.delete(&record.native_id).await {
            Ok(()) | Err(ClientError::NotFound) => Err(CreateError::Record),
            Err(ClientError::Unavailable) => Err(CreateError::Cleanup),
        };
    }
    Ok(record)
}

async fn list_managed_page<C: ProviderConnector, R: RemoteRecordStore>(
    connector: &C,
    records: &R,
    scope: &ProjectScope,
    after: Option<(String, String)>,
) -> (
    Vec<SandboxInfo>,
    Vec<ProviderError>,
    Option<(String, String)>,
) {
    let records = match records.list_page(scope, after).await {
        Ok(records) => records,
        Err(_) => {
            return (
                Vec::new(),
                vec![provider_error(
                    RemoteProvider::Docker,
                    "sandbox record query failed",
                )],
                None,
            );
        }
    };
    let next = (records.len() == 1024)
        .then(|| {
            records.last().map(|record| {
                (
                    record.provider.as_str().to_string(),
                    record.native_id.clone(),
                )
            })
        })
        .flatten();
    let mut data = Vec::new();
    let mut errors = Vec::new();
    for record in &records {
        match describe_record(connector, scope, record).await {
            Ok(info) => data.push(info),
            Err(ClientError::NotFound) => errors.push(provider_error(
                record.provider,
                "recorded sandbox is no longer available",
            )),
            Err(ClientError::Unavailable) => errors.push(provider_error(
                record.provider,
                "provider lookup failed or timed out",
            )),
        }
    }
    (data, errors, next)
}

async fn lookup_managed<C: ProviderConnector, R: RemoteRecordStore>(
    connector: &C,
    records: &R,
    scope: &ProjectScope,
    native_id: &str,
) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
    let records = match records.find(scope, native_id).await {
        Ok(records) => records,
        Err(_) => {
            return (
                Vec::new(),
                vec![provider_error(
                    RemoteProvider::Docker,
                    "sandbox record query failed",
                )],
            );
        }
    };
    let mut data = Vec::new();
    let mut errors = Vec::new();
    for record in &records {
        match describe_record(connector, scope, record).await {
            Ok(info) => data.push(info),
            Err(ClientError::NotFound) => {}
            Err(ClientError::Unavailable) => errors.push(provider_error(
                record.provider,
                "provider lookup failed or timed out",
            )),
        }
    }
    for provider in RemoteProvider::ALL {
        if records.iter().any(|record| record.provider == provider) {
            continue;
        }
        match connector.connect(scope, provider).await {
            Ok(Some(client)) => match client.describe(native_id).await {
                Ok(_) | Err(ClientError::NotFound) => {}
                Err(ClientError::Unavailable) => errors.push(provider_error(
                    provider,
                    "provider lookup failed or timed out",
                )),
            },
            Ok(None) => {}
            Err(_) => errors.push(provider_error(provider, "provider connection failed")),
        }
    }
    (data, errors)
}

async fn describe_record<C: ProviderConnector>(
    connector: &C,
    scope: &ProjectScope,
    record: &RemoteRecord,
) -> Result<SandboxInfo, ClientError> {
    let client = connector
        .connect(scope, record.provider)
        .await
        .map_err(|_| ClientError::Unavailable)?
        .ok_or(ClientError::Unavailable)?;
    let status = client.describe(&record.native_id).await?;
    let status = map_status(status).map_err(|_| ClientError::Unavailable)?;
    Ok(SandboxInfo {
        provider: record.provider.as_str().to_string(),
        status,
    })
}

fn client_error(error: sandbox_driver::Error) -> ClientError {
    match error {
        sandbox_driver::Error::NotFound { .. } | sandbox_driver::Error::NotOwned { .. } => {
            ClientError::NotFound
        }
        _ => ClientError::Unavailable,
    }
}

fn unavailable(provider: RemoteProvider) -> PortError {
    PortError::NotConnected(format!(
        "Sandbox provider '{}' is unavailable.",
        provider.as_str()
    ))
}

fn provider_error(provider: RemoteProvider, message: &str) -> ProviderError {
    ProviderError {
        provider: provider.as_str().to_string(),
        message: message.to_string(),
    }
}

pub(crate) fn map_status(status: DriverStatus) -> Result<SandboxStatus, PortError> {
    Ok(SandboxStatus {
        id: status.id.as_str().to_string(),
        state: map_state(status.state),
        provider_state: String::new(),
        name: None,
        error_reason: None,
        resources: None,
        sandbox_kind: None,
        region: None,
        labels: std::collections::BTreeMap::new(),
        image: status.image,
        snapshot: status.snapshot,
        network: None,
        workspace_ownership: status.workspace_ownership.map(map_ownership),
        web_url: None,
        created_at: map_timestamp(status.created_at),
        updated_at: map_timestamp(status.updated_at),
    })
}

fn map_state(state: DriverState) -> SandboxState {
    match state {
        DriverState::Creating => SandboxState::Creating,
        DriverState::Starting => SandboxState::Starting,
        DriverState::Running => SandboxState::Running,
        DriverState::Stopping => SandboxState::Stopping,
        DriverState::Stopped => SandboxState::Stopped,
        DriverState::Pausing => SandboxState::Pausing,
        DriverState::Paused => SandboxState::Paused,
        DriverState::Resuming => SandboxState::Resuming,
        DriverState::Archiving => SandboxState::Archiving,
        DriverState::Archived => SandboxState::Archived,
        DriverState::Restoring => SandboxState::Restoring,
        DriverState::Resizing => SandboxState::Resizing,
        DriverState::Forking => SandboxState::Forking,
        DriverState::Snapshotting => SandboxState::Snapshotting,
        DriverState::Deleting => SandboxState::Deleting,
        DriverState::Deleted => SandboxState::Deleted,
        DriverState::Error => SandboxState::Error,
        _ => SandboxState::Unknown,
    }
}

fn map_ownership(ownership: WorkspaceOwnership) -> SandboxWorkspaceOwnership {
    match ownership {
        WorkspaceOwnership::Designated => SandboxWorkspaceOwnership::Designated,
        WorkspaceOwnership::Managed => SandboxWorkspaceOwnership::Managed,
        _ => SandboxWorkspaceOwnership::Designated,
    }
}

fn map_timestamp(time: Option<SystemTime>) -> Option<String> {
    time.and_then(|time| jiff::Timestamp::try_from(time).ok())
        .map(|time| time.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use sandbox_driver::SandboxSource;

    use super::*;

    struct FakeClient {
        deleted: Arc<Mutex<Vec<String>>>,
        fail_delete: bool,
        describe_error: ClientError,
    }

    #[async_trait]
    impl ProviderClient for FakeClient {
        async fn create(&self, _spec: &SandboxSpec) -> Result<CreatedSandbox, ClientError> {
            Ok(CreatedSandbox {
                native_id: "native".to_string(),
                working_directory: "/workspace".to_string(),
            })
        }

        async fn attach(&self, _native_id: &str) -> Result<Arc<dyn Sandbox>, ClientError> {
            Err(ClientError::NotFound)
        }

        async fn describe(&self, _native_id: &str) -> Result<DriverStatus, ClientError> {
            Err(self.describe_error)
        }

        async fn delete(&self, native_id: &str) -> Result<(), ClientError> {
            self.deleted
                .lock()
                .map_err(|_| ClientError::Unavailable)?
                .push(native_id.to_string());
            if self.fail_delete {
                Err(ClientError::Unavailable)
            } else {
                Ok(())
            }
        }
    }

    struct FakeConnector {
        client: Arc<FakeClient>,
    }

    #[async_trait]
    impl ProviderConnector for FakeConnector {
        async fn connect(
            &self,
            _scope: &ProjectScope,
            _provider: RemoteProvider,
        ) -> Result<Option<Arc<dyn ProviderClient>>, PortError> {
            Ok(Some(self.client.clone()))
        }
    }

    #[derive(Default)]
    struct FakeRecords {
        inserted: Mutex<Vec<RemoteRecord>>,
        fail_insert: bool,
    }

    #[async_trait]
    impl RemoteRecordStore for FakeRecords {
        async fn insert(&self, record: &RemoteRecord) -> Result<(), RecordError> {
            if self.fail_insert {
                return Err(RecordError::Database);
            }
            self.inserted
                .lock()
                .map_err(|_| RecordError::Database)?
                .push(record.clone());
            Ok(())
        }

        async fn list_page(
            &self,
            _scope: &ProjectScope,
            _after: Option<(String, String)>,
        ) -> Result<Vec<RemoteRecord>, RecordError> {
            Ok(Vec::new())
        }

        async fn list_for_run(
            &self,
            _scope: &ProjectScope,
            _run_id: Uuid,
        ) -> Result<Vec<RemoteRecord>, RecordError> {
            Ok(Vec::new())
        }

        async fn find(
            &self,
            _scope: &ProjectScope,
            _native_id: &str,
        ) -> Result<Vec<RemoteRecord>, RecordError> {
            Ok(Vec::new())
        }
    }

    fn fixture(
        fail_insert: bool,
        fail_delete: bool,
    ) -> (FakeConnector, FakeRecords, Arc<Mutex<Vec<String>>>) {
        let deleted = Arc::new(Mutex::new(Vec::new()));
        (
            FakeConnector {
                client: Arc::new(FakeClient {
                    deleted: deleted.clone(),
                    fail_delete,
                    describe_error: ClientError::NotFound,
                }),
            },
            FakeRecords {
                inserted: Mutex::new(Vec::new()),
                fail_insert,
            },
            deleted,
        )
    }

    #[tokio::test]
    async fn creation_saves_the_native_id_and_scope() {
        let (connector, records, deleted) = fixture(false, false);
        let scope = ProjectScope::new("org", Uuid::new_v4());
        let run = Uuid::new_v4();
        let spec = SandboxSpec::new(SandboxSource::Image {
            reference: "ubuntu:24.04".into(),
        });
        let record = create_recorded(
            &connector,
            &records,
            &scope,
            run,
            RemoteProvider::Docker,
            &spec,
        )
        .await
        .unwrap_or_else(|error| panic!("create: {error:?}"));
        assert_eq!(record.native_id, "native");
        assert_eq!(record.run_id, run);
        assert_eq!(
            records.inserted.lock().map(|records| records.len()).ok(),
            Some(1)
        );
        assert!(
            deleted
                .lock()
                .map(|deleted| deleted.is_empty())
                .unwrap_or(false)
        );
    }

    #[tokio::test]
    async fn failed_record_save_compensates_provider_creation() {
        let (connector, records, deleted) = fixture(true, false);
        let result = create_recorded(
            &connector,
            &records,
            &ProjectScope::new("org", Uuid::new_v4()),
            Uuid::new_v4(),
            RemoteProvider::Docker,
            &SandboxSpec::new(SandboxSource::Image {
                reference: "ubuntu:24.04".into(),
            }),
        )
        .await;
        assert_eq!(result.err(), Some(CreateError::Record));
        assert_eq!(
            deleted.lock().map(|deleted| deleted.as_slice()),
            Ok(&["native".to_string()][..])
        );
    }

    #[tokio::test]
    async fn failed_compensation_is_not_reported_as_a_clean_save_failure() {
        let (connector, records, _) = fixture(true, true);
        let result = create_recorded(
            &connector,
            &records,
            &ProjectScope::new("org", Uuid::new_v4()),
            Uuid::new_v4(),
            RemoteProvider::Docker,
            &SandboxSpec::new(SandboxSource::Image {
                reference: "ubuntu:24.04".into(),
            }),
        )
        .await;
        assert_eq!(result.err(), Some(CreateError::Cleanup));
    }

    #[tokio::test]
    async fn lookup_without_a_record_reports_provider_outages() {
        let connector = FakeConnector {
            client: Arc::new(FakeClient {
                deleted: Arc::new(Mutex::new(Vec::new())),
                fail_delete: false,
                describe_error: ClientError::Unavailable,
            }),
        };
        let (data, errors) = lookup_managed(
            &connector,
            &FakeRecords::default(),
            &ProjectScope::new("org", Uuid::new_v4()),
            "missing",
        )
        .await;
        assert!(data.is_empty());
        assert_eq!(errors.len(), RemoteProvider::ALL.len());
        assert!(
            errors
                .iter()
                .all(|error| error.message == "provider lookup failed or timed out")
        );
    }

    #[test]
    fn provider_only_values_do_not_cross_the_fabro_boundary() {
        let mut status = DriverStatus::new(
            SandboxId::try_new("sandbox").unwrap_or_else(|error| panic!("id: {error}")),
            DriverState::Running,
        );
        status.provider_state = "secret provider state".to_string();
        status.name = Some("provider name".to_string());
        status.error_reason = Some("provider detail".to_string());
        status
            .labels
            .insert("credential".to_string(), "secret".to_string());
        let mapped = map_status(status).unwrap_or_else(|error| panic!("status: {error}"));
        assert!(mapped.provider_state.is_empty());
        assert_eq!(mapped.name, None);
        assert_eq!(mapped.error_reason, None);
        assert!(mapped.labels.is_empty());
    }
}
