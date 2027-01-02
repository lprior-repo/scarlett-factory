use std::sync::Mutex;

use sandbox_driver::{Sandbox, SandboxSource, SandboxStatus as DriverStatus};

use super::super::run_api_sandboxes::PortError;
use super::*;

#[derive(Default)]
struct FakeClient {
    creates: Mutex<Vec<SandboxSpec>>,
    create_error: Mutex<Option<ClientError>>,
    recovered: Mutex<Option<CreatedSandbox>>,
    recover_error: Mutex<Option<ClientError>>,
    recover_calls: Mutex<u32>,
    deleted: Mutex<Vec<String>>,
}

#[async_trait]
impl ProviderClient for FakeClient {
    async fn create(&self, spec: &SandboxSpec) -> Result<CreatedSandbox, ClientError> {
        self.creates
            .lock()
            .map_err(|_| ClientError::Unavailable)?
            .push(spec.clone());
        if let Some(error) = self
            .create_error
            .lock()
            .map_err(|_| ClientError::Unavailable)?
            .take()
        {
            return Err(error);
        }
        Ok(CreatedSandbox {
            native_id: "native".to_string(),
            working_directory: "/workspace".to_string(),
        })
    }

    async fn find(&self, _reference: &str, _owner: &str) -> Result<Option<String>, ClientError> {
        Ok(None)
    }

    async fn recover(
        &self,
        _reference: &str,
        _owner: &str,
    ) -> Result<Option<CreatedSandbox>, ClientError> {
        *self
            .recover_calls
            .lock()
            .map_err(|_| ClientError::Unavailable)? += 1;
        if let Some(error) = self
            .recover_error
            .lock()
            .map_err(|_| ClientError::Unavailable)?
            .take()
        {
            return Err(error);
        }
        Ok(self
            .recovered
            .lock()
            .map_err(|_| ClientError::Unavailable)?
            .take())
    }

    async fn attach(&self, _native_id: &str) -> Result<Arc<dyn Sandbox>, ClientError> {
        Err(ClientError::NotFound)
    }

    async fn describe(&self, _native_id: &str) -> Result<DriverStatus, ClientError> {
        Err(ClientError::NotFound)
    }

    async fn delete(&self, native_id: &str) -> Result<(), ClientError> {
        self.deleted
            .lock()
            .map_err(|_| ClientError::Unavailable)?
            .push(native_id.to_string());
        Ok(())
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
struct FakeStore {
    claim: Mutex<Option<Claim>>,
    claims: Mutex<u32>,
    settlement: Mutex<Option<Result<Settlement, sqlx::Error>>>,
    settled: Mutex<Vec<String>>,
    released: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl ProvisioningStore for FakeStore {
    async fn claim(
        &self,
        _scope: &ProjectScope,
        _run_id: Uuid,
        _environment: &ResolvedSandboxEnvironment,
    ) -> Result<Claim, sqlx::Error> {
        *self.claims.lock().map_err(|_| store_error())? += 1;
        self.claim
            .lock()
            .map_err(|_| store_error())?
            .take()
            .ok_or_else(store_error)
    }

    async fn settle(
        &self,
        lease: &Lease,
        created: &CreatedSandbox,
    ) -> Result<Settlement, sqlx::Error> {
        self.settled
            .lock()
            .map_err(|_| store_error())?
            .push(created.native_id.clone());
        let _ = lease;
        self.settlement
            .lock()
            .map_err(|_| store_error())?
            .take()
            .unwrap_or_else(|| Err(store_error()))
    }

    async fn release(&self, lease: &Lease) -> Result<(), sqlx::Error> {
        self.released
            .lock()
            .map_err(|_| store_error())?
            .push(lease.id);
        Ok(())
    }
}

fn store_error() -> sqlx::Error {
    sqlx::Error::Decode("fake store failure".into())
}

fn environment() -> ResolvedSandboxEnvironment {
    ResolvedSandboxEnvironment {
        provider: RemoteProvider::Docker,
        spec: SandboxSpec::new(SandboxSource::Image {
            reference: "ubuntu:24.04".into(),
        }),
    }
}

fn lease(recovered: bool) -> Lease {
    let id = Uuid::new_v4();
    let environment = environment();
    Lease {
        id,
        token: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        provider: environment.provider,
        environment: named_environment(&environment, id),
        recovered,
    }
}

fn ready(native_id: &str) -> EnsuredSandbox {
    EnsuredSandbox {
        record: RemoteRecord {
            provider: RemoteProvider::Docker,
            native_id: native_id.to_string(),
            org_id: "org".to_string(),
            project_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            machine: None,
            working_directory: "/workspace".to_string(),
            image: None,
            snapshot: None,
        },
        environment: environment(),
    }
}

fn fixture() -> (FakeConnector, Arc<FakeClient>) {
    let client = Arc::new(FakeClient::default());
    (
        FakeConnector {
            client: Arc::clone(&client),
        },
        client,
    )
}

fn scope() -> ProjectScope {
    ProjectScope::new("org", Uuid::new_v4())
}

struct UnservedConnector;

#[async_trait]
impl ProviderConnector for UnservedConnector {
    async fn connect(
        &self,
        _scope: &ProjectScope,
        _provider: RemoteProvider,
    ) -> Result<Option<Arc<dyn ProviderClient>>, PortError> {
        Ok(None)
    }
}

#[tokio::test]
async fn unserved_provider_is_refused_before_provisioning_store_access() {
    let store = FakeStore::default();
    let result = ensure(&UnservedConnector, &store, &scope(), Uuid::new_v4(), &environment()).await;
    assert!(matches!(result, Err(EnsureSandboxError::Permanent("sandbox provider is not configured"))));
    assert_eq!(*store.claims.lock().expect("claims lock"), 0);
}

#[tokio::test]
async fn a_ready_row_is_returned_without_calling_the_provider() {
    let (connector, client) = fixture();
    let store = FakeStore::default();
    *store.claim.lock().expect("claim lock") = Some(Claim::Ready(ready("saved")));
    let ensured = ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment())
        .await
        .expect("ensure");
    assert_eq!(ensured.record.native_id, "saved");
    assert!(client.creates.lock().expect("creates lock").is_empty());
    assert_eq!(*store.claims.lock().expect("claims lock"), 1);
}

#[tokio::test]
async fn a_fresh_claim_creates_a_named_owned_sandbox_and_settles_it() {
    let (connector, client) = fixture();
    let store = FakeStore::default();
    let claimed = lease(false);
    let id = claimed.id;
    *store.claim.lock().expect("claim lock") = Some(Claim::Provision(claimed));
    *store.settlement.lock().expect("settlement lock") =
        Some(Ok(Settlement::Ready(ready("native"))));
    let ensured = ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment())
        .await
        .expect("ensure");
    assert_eq!(ensured.record.native_id, "native");
    let creates = client.creates.lock().expect("creates lock");
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].name.as_deref(), Some(sandbox_name(id).as_str()));
    assert_eq!(
        creates[0].labels.get(OWNER_LABEL).map(String::as_str),
        Some(id.simple().to_string().as_str())
    );
    assert_eq!(
        store.settled.lock().expect("settled lock").as_slice(),
        &["native".to_string()]
    );
}

#[tokio::test]
async fn a_held_lease_or_an_ended_run_never_reaches_the_provider() {
    let (connector, client) = fixture();
    let busy = FakeStore::default();
    *busy.claim.lock().expect("claim lock") = Some(Claim::Busy);
    assert_eq!(
        ensure(&connector, &busy, &scope(), Uuid::new_v4(), &environment())
            .await
            .err(),
        Some(EnsureSandboxError::Retry)
    );
    let ended = FakeStore::default();
    *ended.claim.lock().expect("claim lock") = Some(Claim::RunEnded);
    assert_eq!(
        ensure(&connector, &ended, &scope(), Uuid::new_v4(), &environment())
            .await
            .err(),
        Some(EnsureSandboxError::RunEnded)
    );
    assert!(client.creates.lock().expect("creates lock").is_empty());
}

#[tokio::test]
async fn an_invalid_specification_is_permanent_before_any_store_call() {
    let (connector, _) = fixture();
    let store = FakeStore::default();
    let mut environment = environment();
    environment.spec = SandboxSpec::new(SandboxSource::HostDirectory).working_directory("");
    assert_eq!(
        ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment)
            .await
            .err(),
        Some(EnsureSandboxError::Permanent(
            "sandbox specification is invalid"
        ))
    );
    assert_eq!(*store.claims.lock().expect("claims lock"), 0);
}

#[tokio::test]
async fn a_stale_lease_recovers_the_existing_sandbox_instead_of_creating() {
    let (connector, client) = fixture();
    *client.recovered.lock().expect("recovered lock") = Some(CreatedSandbox {
        native_id: "existing".to_string(),
        working_directory: "/workspace".to_string(),
    });
    let store = FakeStore::default();
    *store.claim.lock().expect("claim lock") = Some(Claim::Provision(lease(true)));
    *store.settlement.lock().expect("settlement lock") =
        Some(Ok(Settlement::Ready(ready("existing"))));
    let ensured = ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment())
        .await
        .expect("ensure");
    assert_eq!(ensured.record.native_id, "existing");
    assert!(client.creates.lock().expect("creates lock").is_empty());
    assert_eq!(*client.recover_calls.lock().expect("recover lock"), 1);
}

#[tokio::test]
async fn a_name_conflict_recovers_instead_of_failing() {
    let (connector, client) = fixture();
    *client.create_error.lock().expect("create error lock") = Some(ClientError::NameConflict);
    *client.recovered.lock().expect("recovered lock") = Some(CreatedSandbox {
        native_id: "existing".to_string(),
        working_directory: "/workspace".to_string(),
    });
    let store = FakeStore::default();
    *store.claim.lock().expect("claim lock") = Some(Claim::Provision(lease(false)));
    *store.settlement.lock().expect("settlement lock") =
        Some(Ok(Settlement::Ready(ready("existing"))));
    let ensured = ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment())
        .await
        .expect("ensure");
    assert_eq!(ensured.record.native_id, "existing");
    assert_eq!(client.creates.lock().expect("creates lock").len(), 1);
}

#[tokio::test]
async fn provider_failures_release_the_lease_and_keep_their_severity() {
    let (connector, client) = fixture();
    let rejected = FakeStore::default();
    let claimed = lease(false);
    let id = claimed.id;
    *rejected.claim.lock().expect("claim lock") = Some(Claim::Provision(claimed));
    *client.create_error.lock().expect("create error lock") = Some(ClientError::Rejected);
    assert!(matches!(
        ensure(
            &connector,
            &rejected,
            &scope(),
            Uuid::new_v4(),
            &environment()
        )
        .await
        .err(),
        Some(EnsureSandboxError::Permanent(_))
    ));
    assert_eq!(
        rejected.released.lock().expect("released lock").as_slice(),
        &[id]
    );
    let transient = FakeStore::default();
    *transient.claim.lock().expect("claim lock") = Some(Claim::Provision(lease(false)));
    *client.create_error.lock().expect("create error lock") = Some(ClientError::Unavailable);
    assert_eq!(
        ensure(
            &connector,
            &transient,
            &scope(),
            Uuid::new_v4(),
            &environment()
        )
        .await
        .err(),
        Some(EnsureSandboxError::Retry)
    );
    assert_eq!(transient.released.lock().expect("released lock").len(), 1);
}

#[tokio::test]
async fn a_settle_discard_deletes_the_created_sandbox() {
    let (connector, client) = fixture();
    let store = FakeStore::default();
    *store.claim.lock().expect("claim lock") = Some(Claim::Provision(lease(false)));
    *store.settlement.lock().expect("settlement lock") = Some(Ok(Settlement::Discard {
        provider: RemoteProvider::Docker,
        reference: "native".to_string(),
        run_ended: true,
    }));
    assert_eq!(
        ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment())
            .await
            .err(),
        Some(EnsureSandboxError::RunEnded)
    );
    assert_eq!(
        client.deleted.lock().expect("deleted lock").as_slice(),
        &["native".to_string()]
    );
}

#[tokio::test]
async fn a_settle_failure_deletes_the_sandbox_and_reports_retry() {
    let (connector, client) = fixture();
    let store = FakeStore::default();
    *store.claim.lock().expect("claim lock") = Some(Claim::Provision(lease(false)));
    *store.settlement.lock().expect("settlement lock") = Some(Err(store_error()));
    assert_eq!(
        ensure(&connector, &store, &scope(), Uuid::new_v4(), &environment())
            .await
            .err(),
        Some(EnsureSandboxError::Retry)
    );
    assert_eq!(
        client.deleted.lock().expect("deleted lock").as_slice(),
        &["native".to_string()]
    );
}

#[test]
fn cleanup_references_fall_back_to_the_deterministic_name() {
    let id = Uuid::new_v4();
    assert_eq!(sandbox_reference(id, None), sandbox_name(id));
    assert_eq!(sandbox_reference(id, Some("")), sandbox_name(id));
    assert_eq!(sandbox_reference(id, Some("native")), "native");
    assert!(sandbox_name(id).starts_with("scarlett-"));
}
