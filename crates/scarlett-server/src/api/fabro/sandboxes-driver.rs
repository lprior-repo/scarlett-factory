use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use sandbox_driver::{
    NetworkPolicy, Resources as DriverResources, SandboxFilter, SandboxId, SandboxProvider,
    SandboxState as DriverState, SandboxStatus as DriverStatus, WorkspaceOwnership,
};
use sqlx::PgPool;
use uuid::Uuid;

use super::fabro_sandboxes::{
    PortError, ProviderError, SandboxCidrAllowList, SandboxDomainAllowList, SandboxInfo,
    SandboxKind, SandboxNetworkNamedPolicy, SandboxNetworkPolicy, SandboxResources, SandboxState,
    SandboxStatus, SandboxWorkspaceOwnership,
};
use crate::units::parity::ProjectScope;

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REMOTE: usize = 1024;
const ORG_LABEL: &str = "scarlett.org";
const PROJECT_LABEL: &str = "scarlett.project";
const RUN_LABEL: &str = "scarlett.run";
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
}

#[derive(Clone, Copy, Debug)]
enum ClientError {
    NotFound,
    Unavailable,
}

#[async_trait]
trait ProviderClient: Send + Sync {
    async fn list(
        &self,
        labels: BTreeMap<String, String>,
    ) -> Result<Vec<DriverStatus>, ClientError>;

    async fn describe(&self, native_id: &str) -> Result<DriverStatus, ClientError>;
}

struct DriverClient {
    provider: Arc<dyn SandboxProvider>,
}

#[async_trait]
impl ProviderClient for DriverClient {
    async fn list(
        &self,
        labels: BTreeMap<String, String>,
    ) -> Result<Vec<DriverStatus>, ClientError> {
        let mut filter = SandboxFilter::default();
        filter.labels = labels;
        tokio::time::timeout(PROVIDER_TIMEOUT, self.provider.list(&filter))
            .await
            .map_err(|_| ClientError::Unavailable)?
            .map_err(client_error)
    }

    async fn describe(&self, native_id: &str) -> Result<DriverStatus, ClientError> {
        let id = SandboxId::try_new(native_id).map_err(|_| ClientError::NotFound)?;
        tokio::time::timeout(PROVIDER_TIMEOUT, async {
            let sandbox = self
                .provider
                .attach(&id, None)
                .await
                .map_err(client_error)?;
            sandbox.describe().await.map_err(client_error)
        })
        .await
        .map_err(|_| ClientError::Unavailable)?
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

impl DriverProviders {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(crate) async fn list_managed(
        &self,
        scope: &ProjectScope,
        run_ids: &BTreeSet<Uuid>,
    ) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
        list_managed(self, scope, run_ids).await
    }

    pub(crate) async fn lookup_managed(
        &self,
        scope: &ProjectScope,
        run_ids: &BTreeSet<Uuid>,
        native_id: &str,
    ) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
        lookup_managed(self, scope, run_ids, native_id).await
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

async fn list_managed<C: ProviderConnector>(
    connector: &C,
    scope: &ProjectScope,
    run_ids: &BTreeSet<Uuid>,
) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
    let mut data = Vec::new();
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    for provider in RemoteProvider::ALL {
        let client = match connector.connect(scope, provider).await {
            Ok(Some(client)) => client,
            Ok(None) => continue,
            Err(_) => {
                errors.push(provider_error(provider, "provider connection failed"));
                continue;
            }
        };
        let statuses = match client.list(scope_labels(scope)).await {
            Ok(statuses) => statuses,
            Err(_) => {
                errors.push(provider_error(
                    provider,
                    "provider listing failed or timed out",
                ));
                continue;
            }
        };
        if statuses.len() > MAX_REMOTE {
            errors.push(provider_error(provider, "provider listing limit exceeded"));
        }
        for status in statuses.into_iter().take(MAX_REMOTE) {
            let Some(status) = owned_status(status, scope, run_ids) else {
                continue;
            };
            if !seen.insert((provider, status.id.as_str().to_string())) {
                continue;
            }
            match map_status(status) {
                Ok(status) => data.push(SandboxInfo {
                    provider: provider.as_str().to_string(),
                    status,
                }),
                Err(_) => errors.push(provider_error(provider, "provider status was invalid")),
            }
        }
    }
    (data, errors)
}

async fn lookup_managed<C: ProviderConnector>(
    connector: &C,
    scope: &ProjectScope,
    run_ids: &BTreeSet<Uuid>,
    native_id: &str,
) -> (Vec<SandboxInfo>, Vec<ProviderError>) {
    let mut data = Vec::new();
    let mut errors = Vec::new();
    for provider in RemoteProvider::ALL {
        let client = match connector.connect(scope, provider).await {
            Ok(Some(client)) => client,
            Ok(None) => continue,
            Err(_) => {
                errors.push(provider_error(provider, "provider connection failed"));
                continue;
            }
        };
        let status = match client.describe(native_id).await {
            Ok(status) => status,
            Err(ClientError::NotFound) => continue,
            Err(ClientError::Unavailable) => {
                errors.push(provider_error(
                    provider,
                    "provider lookup failed or timed out",
                ));
                continue;
            }
        };
        let Some(status) = owned_status(status, scope, run_ids) else {
            continue;
        };
        match map_status(status) {
            Ok(status) => data.push(SandboxInfo {
                provider: provider.as_str().to_string(),
                status,
            }),
            Err(_) => errors.push(provider_error(provider, "provider status was invalid")),
        }
    }
    (data, errors)
}

fn scope_labels(scope: &ProjectScope) -> BTreeMap<String, String> {
    BTreeMap::from([
        (ORG_LABEL.to_string(), scope.org_id().to_string()),
        (PROJECT_LABEL.to_string(), scope.project_id().to_string()),
    ])
}

fn owned_status(
    status: DriverStatus,
    scope: &ProjectScope,
    run_ids: &BTreeSet<Uuid>,
) -> Option<DriverStatus> {
    let labels = &status.labels;
    if labels.get(ORG_LABEL).map(String::as_str) != Some(scope.org_id())
        || labels.get(PROJECT_LABEL).map(String::as_str)
            != Some(scope.project_id().to_string().as_str())
    {
        return None;
    }
    let run_id = labels.get(RUN_LABEL)?.parse::<Uuid>().ok()?;
    run_ids.contains(&run_id).then_some(status)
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
        provider_state: status.provider_state,
        name: status.name,
        error_reason: status.error_reason,
        resources: status.resources.map(map_resources).transpose()?,
        sandbox_kind: status.sandbox_kind.map(map_kind),
        region: status.region,
        labels: status.labels,
        image: status.image,
        snapshot: status.snapshot,
        network: status.network.map(map_network),
        workspace_ownership: status.workspace_ownership.map(map_ownership),
        web_url: status.web_url,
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

fn map_resources(resources: DriverResources) -> Result<SandboxResources, PortError> {
    let invalid = || PortError::Provider("provider resources were invalid".to_string());
    Ok(SandboxResources {
        cpu_cores: resources.cpu_cores.map(i64::from),
        memory_mb: resources
            .memory_mb
            .map(i64::try_from)
            .transpose()
            .map_err(|_| invalid())?,
        disk_mb: resources
            .disk_mb
            .map(i64::try_from)
            .transpose()
            .map_err(|_| invalid())?,
        gpus: resources.gpus.map(i64::from),
    })
}

fn map_kind(kind: sandbox_driver::SandboxKind) -> SandboxKind {
    match kind {
        sandbox_driver::SandboxKind::Container => SandboxKind::Container,
        sandbox_driver::SandboxKind::VirtualMachine => SandboxKind::VirtualMachine,
        _ => SandboxKind::Unknown,
    }
}

fn map_network(network: NetworkPolicy) -> SandboxNetworkPolicy {
    match network {
        NetworkPolicy::ProviderDefault => {
            SandboxNetworkPolicy::Named(SandboxNetworkNamedPolicy::ProviderDefault)
        }
        NetworkPolicy::AllowAll => SandboxNetworkPolicy::Named(SandboxNetworkNamedPolicy::AllowAll),
        NetworkPolicy::Block => SandboxNetworkPolicy::Named(SandboxNetworkNamedPolicy::Block),
        NetworkPolicy::CidrAllowList { cidrs } => SandboxNetworkPolicy::CidrAllowList {
            cidr_allow_list: SandboxCidrAllowList { cidrs },
        },
        NetworkPolicy::DomainAllowList { domains } => SandboxNetworkPolicy::DomainAllowList {
            domain_allow_list: SandboxDomainAllowList { domains },
        },
        _ => SandboxNetworkPolicy::Named(SandboxNetworkNamedPolicy::ProviderDefault),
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
    use super::*;

    struct FakeClient {
        result: Result<Vec<DriverStatus>, ClientError>,
    }

    #[async_trait]
    impl ProviderClient for FakeClient {
        async fn list(
            &self,
            _labels: BTreeMap<String, String>,
        ) -> Result<Vec<DriverStatus>, ClientError> {
            self.result.clone()
        }

        async fn describe(&self, native_id: &str) -> Result<DriverStatus, ClientError> {
            self.result
                .clone()?
                .into_iter()
                .find(|status| status.id.as_str() == native_id)
                .ok_or(ClientError::NotFound)
        }
    }

    struct FakeConnector {
        clients: BTreeMap<RemoteProvider, Arc<dyn ProviderClient>>,
    }

    #[async_trait]
    impl ProviderConnector for FakeConnector {
        async fn connect(
            &self,
            _scope: &ProjectScope,
            provider: RemoteProvider,
        ) -> Result<Option<Arc<dyn ProviderClient>>, PortError> {
            Ok(self.clients.get(&provider).cloned())
        }
    }

    fn status(id: &str, org: &str, project: Uuid, run: Uuid) -> DriverStatus {
        let mut status = DriverStatus::new(
            SandboxId::try_new(id).unwrap_or_else(|error| panic!("id: {error}")),
            DriverState::Running,
        );
        status.labels = BTreeMap::from([
            (ORG_LABEL.to_string(), org.to_string()),
            (PROJECT_LABEL.to_string(), project.to_string()),
            (RUN_LABEL.to_string(), run.to_string()),
        ]);
        status
    }

    fn connector(
        provider: RemoteProvider,
        result: Result<Vec<DriverStatus>, ClientError>,
    ) -> FakeConnector {
        FakeConnector {
            clients: BTreeMap::from([(
                provider,
                Arc::new(FakeClient { result }) as Arc<dyn ProviderClient>,
            )]),
        }
    }

    #[tokio::test]
    async fn inventory_excludes_foreign_runs() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let scope = ProjectScope::new("org", project);
        let connector = connector(
            RemoteProvider::Docker,
            Ok(vec![
                status("mine", "org", project, run),
                status("foreign", "other", project, run),
                status("unknown-run", "org", project, Uuid::new_v4()),
            ]),
        );
        let (data, errors) = list_managed(&connector, &scope, &BTreeSet::from([run])).await;
        assert_eq!(data.len(), 1);
        assert_eq!(data[0].status.id, "mine");
        assert!(errors.is_empty());
    }

    #[tokio::test]
    async fn lookup_detects_cross_provider_conflicts() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let scope = ProjectScope::new("org", project);
        let owned = status("shared", "org", project, run);
        let connector = FakeConnector {
            clients: BTreeMap::from([
                (
                    RemoteProvider::Docker,
                    Arc::new(FakeClient {
                        result: Ok(vec![owned.clone()]),
                    }) as Arc<dyn ProviderClient>,
                ),
                (
                    RemoteProvider::Daytona,
                    Arc::new(FakeClient {
                        result: Ok(vec![owned]),
                    }) as Arc<dyn ProviderClient>,
                ),
            ]),
        };
        let (data, errors) =
            lookup_managed(&connector, &scope, &BTreeSet::from([run]), "shared").await;
        assert_eq!(data.len(), 2);
        assert!(errors.is_empty());
    }

    #[tokio::test]
    async fn provider_failure_does_not_hide_other_provider_results() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let scope = ProjectScope::new("org", project);
        let connector = FakeConnector {
            clients: BTreeMap::from([
                (
                    RemoteProvider::Docker,
                    Arc::new(FakeClient {
                        result: Ok(vec![status("mine", "org", project, run)]),
                    }) as Arc<dyn ProviderClient>,
                ),
                (
                    RemoteProvider::Daytona,
                    Arc::new(FakeClient {
                        result: Err(ClientError::Unavailable),
                    }) as Arc<dyn ProviderClient>,
                ),
            ]),
        };
        let (data, errors) = list_managed(&connector, &scope, &BTreeSet::from([run])).await;
        assert_eq!(data.len(), 1);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].provider, "daytona");
    }

    #[test]
    fn network_and_resource_values_cross_the_port_boundary() {
        let mut status = DriverStatus::new(
            SandboxId::try_new("sandbox").unwrap_or_else(|error| panic!("id: {error}")),
            DriverState::Running,
        );
        status.network = Some(NetworkPolicy::DomainAllowList {
            domains: vec!["example.com".to_string()],
        });
        let mut resources = DriverResources::default();
        resources.cpu_cores = Some(2);
        resources.memory_mb = Some(4096);
        status.resources = Some(resources);
        let mapped = map_status(status).unwrap_or_else(|error| panic!("status: {error}"));
        assert_eq!(mapped.resources.map(|value| value.cpu_cores), Some(Some(2)));
        assert!(matches!(
            mapped.network,
            Some(SandboxNetworkPolicy::DomainAllowList { .. })
        ));
    }
}
