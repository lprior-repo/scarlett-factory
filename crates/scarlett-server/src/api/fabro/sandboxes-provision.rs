use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sandbox_driver::SandboxSpec;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::fabro_sandboxes_driver::{
    ClientError, CreatedSandbox, DriverProviders, OWNER_LABEL, ProviderClient, ProviderConnector,
    RemoteProvider, RemoteRecord,
};
use crate::units::parity::ProjectScope;

pub(crate) const LEASE_SECS: f64 = 300.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ResolvedSandboxEnvironment {
    pub provider: RemoteProvider,
    pub spec: SandboxSpec,
}

#[derive(Clone, Debug)]
pub(crate) struct EnsuredSandbox {
    pub record: RemoteRecord,
    pub environment: ResolvedSandboxEnvironment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EnsureSandboxError {
    Retry,
    Permanent(&'static str),
    RunEnded,
}

#[derive(Clone, Debug)]
pub(crate) struct Lease {
    id: Uuid,
    token: Uuid,
    run_id: Uuid,
    provider: RemoteProvider,
    environment: ResolvedSandboxEnvironment,
    recovered: bool,
}

#[derive(Debug)]
enum Claim {
    Ready(EnsuredSandbox),
    Provision(Lease),
    Busy,
    RunEnded,
}

#[derive(Debug)]
enum Settlement {
    Ready(EnsuredSandbox),
    Discard {
        provider: RemoteProvider,
        reference: String,
        run_ended: bool,
    },
}

#[async_trait]
trait ProvisioningStore: Send + Sync {
    async fn claim(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        environment: &ResolvedSandboxEnvironment,
    ) -> Result<Claim, sqlx::Error>;

    async fn settle(
        &self,
        lease: &Lease,
        created: &CreatedSandbox,
    ) -> Result<Settlement, sqlx::Error>;

    async fn release(&self, lease: &Lease) -> Result<(), sqlx::Error>;
}

pub(crate) fn sandbox_name(id: Uuid) -> String {
    format!("scarlett-{}", id.simple())
}

pub(crate) fn sandbox_reference(id: Uuid, native_id: Option<&str>) -> String {
    native_id
        .filter(|native_id| !native_id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| sandbox_name(id))
}

fn named_spec(environment: &ResolvedSandboxEnvironment, id: Uuid) -> SandboxSpec {
    let mut spec = environment.spec.clone();
    spec.name = Some(sandbox_name(id));
    spec.labels
        .insert(OWNER_LABEL.to_string(), id.simple().to_string());
    spec
}

fn named_environment(
    environment: &ResolvedSandboxEnvironment,
    id: Uuid,
) -> ResolvedSandboxEnvironment {
    ResolvedSandboxEnvironment {
        provider: environment.provider,
        spec: named_spec(environment, id),
    }
}

fn decode_environment(
    value: &serde_json::Value,
) -> Result<ResolvedSandboxEnvironment, sqlx::Error> {
    serde_json::from_value(value.clone()).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

fn encode_environment(
    environment: &ResolvedSandboxEnvironment,
) -> Result<serde_json::Value, sqlx::Error> {
    serde_json::to_value(environment).map_err(|error| sqlx::Error::Encode(Box::new(error)))
}

fn advisory_key(run_id: Uuid) -> i64 {
    let bytes = run_id.into_bytes();
    i64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

impl DriverProviders {
    pub(crate) async fn ensure_run_sandbox(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        environment: &ResolvedSandboxEnvironment,
    ) -> Result<EnsuredSandbox, EnsureSandboxError> {
        let store = PgProvisioning::new(self.pool().clone());
        ensure(self, &store, scope, run_id, environment).await
    }
}

async fn ensure<C: ProviderConnector, S: ProvisioningStore>(
    connector: &C,
    store: &S,
    scope: &ProjectScope,
    run_id: Uuid,
    environment: &ResolvedSandboxEnvironment,
) -> Result<EnsuredSandbox, EnsureSandboxError> {
    if environment.spec.validate().is_err() {
        return Err(EnsureSandboxError::Permanent(
            "sandbox specification is invalid",
        ));
    }
    let claim = store
        .claim(scope, run_id, environment)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "sandbox provisioning claim failed");
            EnsureSandboxError::Retry
        })?;
    let lease = match claim {
        Claim::Ready(ensured) => return Ok(ensured),
        Claim::RunEnded => return Err(EnsureSandboxError::RunEnded),
        Claim::Busy => return Err(EnsureSandboxError::Retry),
        Claim::Provision(lease) => lease,
    };
    provision(connector, store, scope, &lease).await
}

async fn provision<C: ProviderConnector, S: ProvisioningStore>(
    connector: &C,
    store: &S,
    scope: &ProjectScope,
    lease: &Lease,
) -> Result<EnsuredSandbox, EnsureSandboxError> {
    let client = match connector.connect(scope, lease.provider).await {
        Ok(Some(client)) => client,
        Ok(None) => {
            return Err(abandon(
                store,
                lease,
                EnsureSandboxError::Permanent("sandbox provider is not configured"),
            )
            .await);
        }
        Err(error) => {
            tracing::warn!(%error, "sandbox provider connection failed");
            return Err(abandon(store, lease, EnsureSandboxError::Retry).await);
        }
    };
    let created = match create_or_recover(client.as_ref(), lease).await {
        Ok(created) => created,
        Err(error) => return Err(abandon(store, lease, error).await),
    };
    match store.settle(lease, &created).await {
        Ok(Settlement::Ready(ensured)) => Ok(ensured),
        Ok(Settlement::Discard {
            provider,
            reference,
            run_ended,
        }) => {
            let _ = delete_reference(connector, scope, provider, &reference).await;
            Err(if run_ended {
                EnsureSandboxError::RunEnded
            } else {
                EnsureSandboxError::Retry
            })
        }
        Err(error) => {
            tracing::warn!(%error, "sandbox provisioning settle failed");
            let _ = delete_reference(connector, scope, lease.provider, &created.native_id).await;
            Err(EnsureSandboxError::Retry)
        }
    }
}

async fn create_or_recover(
    client: &dyn ProviderClient,
    lease: &Lease,
) -> Result<CreatedSandbox, EnsureSandboxError> {
    let reference = sandbox_name(lease.id);
    let owner = lease.id.simple().to_string();
    if lease.recovered {
        if let Some(found) = recover(client, &reference, &owner).await? {
            return Ok(found);
        }
    }
    let spec = named_spec(&lease.environment, lease.id);
    match client.create(&spec).await {
        Ok(created) => Ok(created),
        Err(ClientError::NameConflict) => match recover(client, &reference, &owner).await? {
            Some(found) => Ok(found),
            None => Err(EnsureSandboxError::Permanent(
                "sandbox name is already in use by an unmanaged sandbox",
            )),
        },
        Err(ClientError::Rejected) => Err(EnsureSandboxError::Permanent(
            "sandbox provider rejected the specification",
        )),
        Err(ClientError::NotFound | ClientError::Unavailable) => Err(EnsureSandboxError::Retry),
    }
}

async fn recover(
    client: &dyn ProviderClient,
    reference: &str,
    owner: &str,
) -> Result<Option<CreatedSandbox>, EnsureSandboxError> {
    match client.recover(reference, owner).await {
        Ok(found) => Ok(found),
        Err(ClientError::NotFound) => Ok(None),
        Err(ClientError::Rejected | ClientError::NameConflict) => Err(
            EnsureSandboxError::Permanent("sandbox provider rejected the recovery request"),
        ),
        Err(ClientError::Unavailable) => Err(EnsureSandboxError::Retry),
    }
}

async fn abandon<S: ProvisioningStore>(
    store: &S,
    lease: &Lease,
    error: EnsureSandboxError,
) -> EnsureSandboxError {
    if let Err(release) = store.release(lease).await {
        tracing::warn!(%release, "sandbox provisioning lease release failed");
    }
    error
}

async fn delete_reference<C: ProviderConnector>(
    connector: &C,
    scope: &ProjectScope,
    provider: RemoteProvider,
    reference: &str,
) -> Result<(), ()> {
    let client = connector
        .connect(scope, provider)
        .await
        .map_err(|_| ())?
        .ok_or(())?;
    match client.delete(reference).await {
        Ok(()) | Err(ClientError::NotFound) => Ok(()),
        Err(_) => Err(()),
    }
}

#[derive(Clone)]
pub(crate) struct PgProvisioning {
    pool: PgPool,
}

impl PgProvisioning {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

const ACTIVE_RUN: &str = "EXISTS (
    SELECT 1 FROM public.scarlett_api_runs m
    JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
    WHERE m.org=$1 AND m.project_id=CAST($2 AS uuid)::text AND m.run_id=$3
      AND f.status='running')";

#[async_trait]
impl ProvisioningStore for PgProvisioning {
    async fn claim(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        environment: &ResolvedSandboxEnvironment,
    ) -> Result<Claim, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(advisory_key(run_id))
            .execute(&mut *tx)
            .await?;
        let active: bool = sqlx::query_scalar(&format!("SELECT {ACTIVE_RUN}"))
            .bind(scope.org_id())
            .bind(scope.project_id())
            .bind(run_id)
            .fetch_one(&mut *tx)
            .await?;
        if !active {
            sqlx::query(
                "UPDATE public.scarlett_remote_sandboxes
                 SET delete_requested_at=COALESCE(delete_requested_at,now()),
                     next_attempt_at=COALESCE(next_attempt_at,now())
                 WHERE org_id=$1 AND project_id=$2 AND run_id=$3
                   AND deleted_at IS NULL AND delete_requested_at IS NULL",
            )
            .bind(scope.org_id())
            .bind(scope.project_id())
            .bind(run_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(Claim::RunEnded);
        }
        let row = sqlx::query(
            "SELECT id,provider,environment,state,native_id,working_directory,machine,image,snapshot,
                    delete_requested_at,
                    (provisioning_claimed_at IS NOT NULL
                     AND provisioning_claimed_at>now()-make_interval(secs=>$4::double precision)) AS leased
             FROM public.scarlett_remote_sandboxes
             WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND deleted_at IS NULL
             FOR UPDATE",
        )
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(run_id)
        .bind(LEASE_SECS)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            let id = Uuid::new_v4();
            let token = Uuid::new_v4();
            let named = named_environment(environment, id);
            sqlx::query(
                "INSERT INTO public.scarlett_remote_sandboxes
                 (id,provider,org_id,project_id,run_id,environment,state,provisioning_claimed_at,provisioning_token)
                 VALUES ($1,$2,$3,$4,$5,$6,'creating',now(),$7)",
            )
            .bind(id)
            .bind(named.provider.as_str())
            .bind(scope.org_id())
            .bind(scope.project_id())
            .bind(run_id)
            .bind(encode_environment(&named)?)
            .bind(token)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(Claim::Provision(Lease {
                id,
                token,
                run_id,
                provider: named.provider,
                environment: named,
                recovered: false,
            }));
        };
        let id: Uuid = row.try_get("id")?;
        let provider = decode_provider(&row)?;
        let delete_requested: Option<DateTime<Utc>> = row.try_get("delete_requested_at")?;
        if delete_requested.is_some() {
            tx.rollback().await?;
            return Ok(Claim::Busy);
        }
        let state: String = row.try_get("state")?;
        let saved = decode_environment(&row.try_get("environment")?)?;
        if state == "ready" {
            let record = RemoteRecord {
                provider,
                native_id: row.try_get("native_id")?,
                org_id: scope.org_id().to_string(),
                project_id: scope.project_id(),
                run_id,
                machine: row.try_get("machine")?,
                working_directory: row.try_get("working_directory")?,
                image: row.try_get("image")?,
                snapshot: row.try_get("snapshot")?,
            };
            tx.commit().await?;
            return Ok(Claim::Ready(EnsuredSandbox {
                record,
                environment: saved,
            }));
        }
        let leased: bool = row.try_get("leased")?;
        if leased {
            tx.rollback().await?;
            return Ok(Claim::Busy);
        }
        let token = Uuid::new_v4();
        let updated = sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET provisioning_claimed_at=now(),provisioning_token=$1
             WHERE id=$2 AND state='creating' AND deleted_at IS NULL AND delete_requested_at IS NULL",
        )
        .bind(token)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            tx.rollback().await?;
            return Ok(Claim::Busy);
        }
        tx.commit().await?;
        Ok(Claim::Provision(Lease {
            id,
            token,
            run_id,
            provider,
            environment: saved,
            recovered: true,
        }))
    }

    async fn settle(
        &self,
        lease: &Lease,
        created: &CreatedSandbox,
    ) -> Result<Settlement, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT org_id,project_id,run_id,machine,image,snapshot,delete_requested_at
             FROM public.scarlett_remote_sandboxes
             WHERE id=$1 AND provisioning_token=$2 AND state='creating' AND deleted_at IS NULL
             FOR UPDATE",
        )
        .bind(lease.id)
        .bind(lease.token)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.rollback().await?;
            return Ok(Settlement::Discard {
                provider: lease.provider,
                reference: created.native_id.clone(),
                run_ended: false,
            });
        };
        let org_id: String = row.try_get("org_id")?;
        let project_id: Uuid = row.try_get("project_id")?;
        let run_id: Uuid = row.try_get("run_id")?;
        let active: bool = sqlx::query_scalar(&format!("SELECT {ACTIVE_RUN}"))
            .bind(&org_id)
            .bind(project_id)
            .bind(run_id)
            .fetch_one(&mut *tx)
            .await?;
        let requested: Option<DateTime<Utc>> = row.try_get("delete_requested_at")?;
        let discard = !active || requested.is_some();
        sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET state='ready',native_id=$2,working_directory=$3,
                 provisioning_claimed_at=NULL,provisioning_token=NULL,cleanup_error=NULL,
                 delete_requested_at=CASE WHEN $4 THEN delete_requested_at
                     ELSE COALESCE(delete_requested_at,now()) END,
                 next_attempt_at=CASE WHEN $4 THEN next_attempt_at
                     ELSE COALESCE(next_attempt_at,now()) END
             WHERE id=$1",
        )
        .bind(lease.id)
        .bind(&created.native_id)
        .bind(&created.working_directory)
        .bind(!discard)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if discard {
            return Ok(Settlement::Discard {
                provider: lease.provider,
                reference: created.native_id.clone(),
                run_ended: true,
            });
        }
        Ok(Settlement::Ready(EnsuredSandbox {
            record: RemoteRecord {
                provider: lease.provider,
                native_id: created.native_id.clone(),
                org_id,
                project_id,
                run_id,
                machine: row.try_get("machine")?,
                working_directory: created.working_directory.clone(),
                image: row.try_get("image")?,
                snapshot: row.try_get("snapshot")?,
            },
            environment: lease.environment.clone(),
        }))
    }

    async fn release(&self, lease: &Lease) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE public.scarlett_remote_sandboxes
             SET provisioning_claimed_at=NULL,provisioning_token=NULL
             WHERE id=$1 AND provisioning_token=$2 AND state='creating' AND deleted_at IS NULL",
        )
        .bind(lease.id)
        .bind(lease.token)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn decode_provider(row: &sqlx::postgres::PgRow) -> Result<RemoteProvider, sqlx::Error> {
    let provider: String = row.try_get("provider")?;
    RemoteProvider::parse(&provider)
        .ok_or_else(|| sqlx::Error::Decode("invalid remote provider".into()))
}

pub(crate) async fn sweep_abandoned(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.scarlett_remote_sandboxes s
         SET delete_requested_at=COALESCE(s.delete_requested_at,now()),
             next_attempt_at=COALESCE(s.next_attempt_at,now()),cleanup_error=NULL
         WHERE s.deleted_at IS NULL AND s.delete_requested_at IS NULL AND s.state='creating'
           AND (s.provisioning_claimed_at IS NULL
                OR s.provisioning_claimed_at<now()-make_interval(secs=>$1::double precision))
           AND NOT EXISTS (
               SELECT 1 FROM public.scarlett_api_runs m
               JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
               WHERE m.org=s.org_id AND m.project_id=CAST(s.project_id AS text)
                 AND m.run_id=s.run_id AND f.status='running')",
    )
    .bind(LEASE_SECS)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use sandbox_driver::{
        Sandbox, SandboxSource, SandboxState as DriverState, SandboxStatus as DriverStatus,
    };

    use super::super::fabro_sandboxes::PortError;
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

        async fn find(
            &self,
            _reference: &str,
            _owner: &str,
        ) -> Result<Option<String>, ClientError> {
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

    #[test]
    fn driver_status_import_is_used_by_the_fake_client() {
        let status = DriverStatus::new(
            sandbox_driver::SandboxId::try_new("sandbox").expect("id"),
            DriverState::Running,
        );
        assert_eq!(status.state, DriverState::Running);
    }
}
