use std::collections::HashMap;
use std::fs::File;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::workspace::workdir::repository_directory_name;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use super::workspace_fs::publishing::SessionGit;
use super::workspace_fs::{Checkout, FsError, WorkspaceWriter};
use super::workspace_scope::WorkspaceScope;
use super::workspace_snapshot_disk::OwnedSnapshot;
use super::{LiveSession, SessionRegistry};

const MAX_REGISTRATIONS: usize = 256;
const READS_PER_CHECKOUT: u32 = 2;
const MAX_POOL_LEASES: u32 = 32;
const SCOPED: &str = "SELECT true FROM source_control_sessions s \
    JOIN projects p ON p.id::text = s.factory_project_id AND p.org_id = s.org_id \
    JOIN factory_project_repositories l ON l.id::text = s.project_repository_id \
    JOIN factory_project_source_control_connections c ON c.id::text = l.connection_id \
        AND c.factory_project_id = s.factory_project_id \
    JOIN source_control_installations i ON i.id::text = c.installation_id \
        AND i.org_id = s.org_id AND i.integration_id = c.integration_id \
    JOIN source_control_repositories r ON r.id::text = l.repository_id \
        AND r.installation_id = c.installation_id \
    WHERE s.id = $1::uuid AND l.id = $2::uuid AND p.id = $3::uuid AND r.id = $4::uuid \
        AND r.slug = $5 AND s.session_id = $6 AND s.org_id = $7 AND s.user_id = $8 \
        AND (s.visibility IS DISTINCT FROM 'private' OR s.user_id = $9) \
        AND c.integration_id = ANY($10) \
    FOR SHARE OF s, l, c, i, r";

const SNAPSHOT_SUPPORTED: &str = "SELECT true FROM projects p \
    JOIN factory_project_repositories l ON l.id = $2::uuid \
    WHERE p.id = $1::uuid \
        AND NULLIF(btrim(p.workspace_setup_command), '') IS NULL \
        AND NULLIF(btrim(l.setup_command), '') IS NULL \
        AND NULLIF(btrim(l.teardown_command), '') IS NULL \
        AND p.active_template_id IS NULL \
        AND NOT EXISTS ( \
            SELECT FROM factory_project_repositories other \
            JOIN factory_project_source_control_connections oc ON oc.id::text = other.connection_id \
            WHERE oc.factory_project_id = p.id::text AND other.in_environment AND other.id <> l.id \
        ) \
        AND NOT EXISTS (SELECT FROM source_control_session_repositories sr \
            WHERE sr.session_id = $3 AND sr.project_repository_id <> l.id::text)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotPolicy {
    Pinned([u8; 32]),
    Editable([u8; 32]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceBinding {
    pub row_id: Uuid,
    pub link_id: Uuid,
    pub project_id: Uuid,
    pub repository_id: Uuid,
    pub repository_slug: String,
    pub org_id: String,
    pub owner_id: String,
    pub pinned_revision: Option<String>,
}

impl WorkspaceBinding {
    pub fn key(&self) -> String {
        format!("mfw-{}-{}-web-factory", self.link_id, self.row_id)
    }
}

#[derive(Clone, Debug)]
pub struct WorkspaceReadIdentity {
    registration: Arc<WorkspaceRegistration>,
    pinned_revision: String,
}

impl WorkspaceReadIdentity {
    pub fn pinned_revision(&self) -> &str {
        &self.pinned_revision
    }

    pub fn same_registration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.registration, &other.registration)
            && self.pinned_revision == other.pinned_revision
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("The session checkout is not owned by an active runtime session in this scope")]
    WrongScope,
    #[error("The runtime session already has a checkout or has retired")]
    Unavailable,
    #[error("The session requires unsupported setup, teardown or secondary repositories")]
    Unsupported,
    #[error("Pinned local checkout failed: {0}")]
    Materialization(String),
    #[error("The workspace registration limit has been reached")]
    Limit,
    #[error("Workspace database admission is busy")]
    Busy,
    #[error(transparent)]
    Filesystem(#[from] FsError),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
}

#[derive(Debug)]
pub struct WorkspaceRegistration {
    binding: WorkspaceBinding,
    session: Arc<LiveSession>,
    checkout: Mutex<Option<Arc<Checkout>>>,
    snapshot: Mutex<Option<OwnedSnapshot>>,
    readers: Arc<Semaphore>,
    pool_slots: Arc<PoolSlots>,
}

impl WorkspaceRegistration {
    pub fn binding(&self) -> &WorkspaceBinding {
        &self.binding
    }

    pub fn can_write(&self, user_id: &str) -> bool {
        self.binding.owner_id == user_id
            && self
                .snapshot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|snapshot| matches!(snapshot.policy, SnapshotPolicy::Editable(_)))
    }

    pub async fn run_mutation<T: Send + 'static>(
        self: Arc<Self>,
        pool: &PgPool,
        integrations: &'static [&'static str],
        scope: &WorkspaceScope,
        operation: impl FnOnce(WorkspaceWriter<'_>) -> T + Send + 'static,
    ) -> Result<Option<T>, ReadError> {
        if !self.can_write(scope.user_id()) {
            return Ok(None);
        }
        let Some(escrow) = self.acquire(pool, integrations, scope, READS_PER_CHECKOUT)? else {
            return Ok(None);
        };
        escrow
            .run(|checkout| operation(WorkspaceWriter(checkout)))
            .await
    }

    pub fn try_read(
        self: Arc<Self>,
        pool: &PgPool,
        integrations: &'static [&'static str],
        scope: &WorkspaceScope,
    ) -> Result<Option<ReadEscrow>, ReadError> {
        self.acquire(pool, integrations, scope, 1)
    }

    pub async fn run_git<T: Send + 'static>(
        self: Arc<Self>,
        pool: &PgPool,
        scope: &WorkspaceScope,
        integrations: &'static [&'static str],
        operation: impl FnOnce(SessionGit<'_>, &str, &str, &str, &str, &str) -> T + Send + 'static,
    ) -> Result<Option<T>, ReadError> {
        if self.binding.owner_id != scope.user_id()
            || self
                .snapshot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        {
            return Ok(None);
        }
        let row = self.binding.row_id;
        let Some(escrow) = self.acquire(pool, integrations, scope, READS_PER_CHECKOUT)? else {
            return Ok(None);
        };
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            escrow.run_owned(&runtime, |checkout, lease| {
                let (branch, installation, repository, connection, installation_row) = runtime.block_on(sqlx::query_as::<_, (String, String, String, String, String)>(
                    "SELECT s.branch, i.external_id, r.external_id, l.connection_id, i.id::text FROM source_control_sessions s \
                     JOIN factory_project_repositories l ON l.id::text = s.project_repository_id \
                     JOIN source_control_repositories r ON r.id::text = l.repository_id \
                     JOIN source_control_installations i ON i.id::text = r.installation_id \
                     WHERE s.id = $1::uuid"
                ).bind(row.to_string()).fetch_one(&mut **lease))?;
                Ok(operation(SessionGit(checkout), &branch, &installation, &repository, &connection, &installation_row))
            })
        }).await?
    }

    fn acquire(
        self: Arc<Self>,
        pool: &PgPool,
        integrations: &'static [&'static str],
        scope: &WorkspaceScope,
        permits: u32,
    ) -> Result<Option<ReadEscrow>, ReadError> {
        if !scope.permits(&self.binding) || integrations.is_empty() || !self.is_live() {
            return Ok(None);
        }
        let checkout = self.checkout.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(checkout) = checkout
            .as_ref()
            .filter(|_| !self.session.checkout_retired())
        else {
            return Ok(None);
        };
        let denied = || {
            if scope.user_id() == self.binding.owner_id {
                Err(ReadError::Busy)
            } else {
                Ok(None)
            }
        };
        let Ok(reader) = self.readers.clone().try_acquire_many_owned(permits) else {
            return denied();
        };
        let Some(slot) = self.pool_slots.try_acquire(pool) else {
            return denied();
        };
        Ok(Some(ReadEscrow {
            checkout: checkout.clone(),
            registration: self.clone(),
            pool: pool.clone(),
            integrations,
            user_id: scope.user_id().to_owned(),
            project_id: scope.project_id(),
            org_id: scope.org_id().to_owned(),
            _slot: slot,
            _reader: reader,
        }))
    }

    fn is_live(&self) -> bool {
        !self.session.checkout_retired()
            && self.session.workspace_running()
            && session_matches(&self.session, &self.binding)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("Workspace filesystem is busy")]
    Busy,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
}

pub struct ReadEscrow {
    checkout: Arc<Checkout>,
    registration: Arc<WorkspaceRegistration>,
    pool: PgPool,
    integrations: &'static [&'static str],
    user_id: String,
    project_id: Uuid,
    org_id: String,
    _slot: PoolSlot,
    _reader: OwnedSemaphorePermit,
}

pub struct WorkspaceReadLease {
    identity: WorkspaceReadIdentity,
    _checkout: Arc<Checkout>,
    _scope: Transaction<'static, Postgres>,
    _slot: PoolSlot,
    _reader: OwnedSemaphorePermit,
}

impl WorkspaceReadLease {
    pub fn pinned_revision(&self) -> &str {
        self.identity.pinned_revision()
    }

    pub fn identity(&self) -> &WorkspaceReadIdentity {
        &self.identity
    }

    pub async fn release(self) -> Result<(), ReadError> {
        let Self {
            _scope,
            _checkout,
            _slot,
            _reader,
            ..
        } = self;
        _scope.rollback().await?;
        drop((_checkout, _slot, _reader));
        Ok(())
    }
}

impl ReadEscrow {
    fn scope(&self) -> WorkspaceScope {
        WorkspaceScope::new(self.org_id.clone(), self.project_id, self.user_id.clone())
    }

    pub async fn run<T: Send + 'static>(
        self,
        read: impl FnOnce(&Checkout) -> T + Send + 'static,
    ) -> Result<Option<T>, ReadError> {
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            self.run_owned(&runtime, |checkout, _| Ok(read(checkout)))
        })
        .await?
    }

    fn run_owned<T>(
        self,
        runtime: &tokio::runtime::Handle,
        read: impl FnOnce(&Checkout, &mut Transaction<'static, Postgres>) -> Result<T, ReadError>,
    ) -> Result<Option<T>, ReadError> {
        let entry = &self.registration;
        if !entry.is_live() {
            return Ok(None);
        }
        let scope = self.scope();
        let Some(lease) = runtime.block_on(authorize(
            &self.pool,
            self.integrations,
            &scope,
            entry.session.id(),
            &entry.binding,
        ))?
        else {
            return Ok(None);
        };
        let mut lease = lease;
        let supported = runtime.block_on(snapshot_supported(
            &mut lease,
            entry.session.id(),
            &entry.binding,
        ));
        let value =
            (matches!(supported, Ok(true)) && entry.is_live() && self.checkout.is_current())
                .then(|| read(&self.checkout, &mut lease))
                .transpose();
        let released = runtime.block_on(lease.rollback());
        supported?;
        released?;
        value
    }

    pub async fn verify_identity(
        self,
        expected: &WorkspaceReadIdentity,
    ) -> Result<Option<WorkspaceReadLease>, ReadError> {
        if !Arc::ptr_eq(&self.registration, &expected.registration)
            || self.registration.binding.pinned_revision.as_deref()
                != Some(expected.pinned_revision())
        {
            return Ok(None);
        }
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || self.verify_owned(&runtime)).await?
    }

    fn verify_owned(
        self,
        runtime: &tokio::runtime::Handle,
    ) -> Result<Option<WorkspaceReadLease>, ReadError> {
        let entry = &self.registration;
        if !entry.is_live() {
            return Ok(None);
        }
        let request = self.scope();
        let mut scope = match runtime.block_on(authorize(
            &self.pool,
            self.integrations,
            &request,
            entry.session.id(),
            &entry.binding,
        ))? {
            Some(scope) => scope,
            None => return Ok(None),
        };
        let pinned_revision = match entry.binding.pinned_revision.clone() {
            Some(revision) => revision,
            None => {
                runtime.block_on(scope.rollback())?;
                return Ok(None);
            }
        };
        match runtime.block_on(snapshot_supported(
            &mut scope,
            entry.session.id(),
            &entry.binding,
        )) {
            Ok(true) if entry.is_live() && self.checkout.is_current() => {
                Ok(Some(WorkspaceReadLease {
                    identity: WorkspaceReadIdentity {
                        registration: entry.clone(),
                        pinned_revision,
                    },
                    _checkout: self.checkout,
                    _scope: scope,
                    _slot: self._slot,
                    _reader: self._reader,
                }))
            }
            result => {
                let released = runtime.block_on(scope.rollback());
                if let Err(error) = released {
                    return Err(error.into());
                }
                match result {
                    Err(error) => Err(error.into()),
                    Ok(_) => Ok(None),
                }
            }
        }
    }

    pub async fn run_with_identity<T: Send + 'static>(
        self,
        read: impl FnOnce(&Checkout, &str) -> T + Send + 'static,
    ) -> Result<Option<(T, WorkspaceReadIdentity)>, ReadError> {
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || self.run_owned_with_identity(&runtime, read)).await?
    }

    fn run_owned_with_identity<T>(
        self,
        runtime: &tokio::runtime::Handle,
        read: impl FnOnce(&Checkout, &str) -> T,
    ) -> Result<Option<(T, WorkspaceReadIdentity)>, ReadError> {
        let entry = &self.registration;
        if !entry.is_live() {
            return Ok(None);
        }
        let scope = self.scope();
        let Some(lease) = runtime.block_on(authorize(
            &self.pool,
            self.integrations,
            &scope,
            entry.session.id(),
            &entry.binding,
        ))?
        else {
            return Ok(None);
        };
        let mut lease = lease;
        let supported = runtime.block_on(snapshot_supported(
            &mut lease,
            entry.session.id(),
            &entry.binding,
        ));
        let value =
            if matches!(supported, Ok(true)) && entry.is_live() && self.checkout.is_current() {
                entry.binding.pinned_revision.as_ref().map(|revision| {
                    (
                        read(&self.checkout, revision),
                        WorkspaceReadIdentity {
                            registration: entry.clone(),
                            pinned_revision: revision.clone(),
                        },
                    )
                })
            } else {
                None
            };
        let released = runtime.block_on(lease.rollback());
        supported?;
        released?;
        Ok(value)
    }
}

#[derive(Debug, Default)]
struct PoolSlots(AtomicU32);

impl PoolSlots {
    fn try_acquire(self: &Arc<Self>, pool: &PgPool) -> Option<PoolSlot> {
        let limit = pool
            .options()
            .get_max_connections()
            .saturating_sub(1)
            .min(MAX_POOL_LEASES);
        self.0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used < limit).then(|| used + 1)
            })
            .ok()?;
        Some(PoolSlot {
            slots: self.clone(),
        })
    }
}

struct PoolSlot {
    slots: Arc<PoolSlots>,
}

impl Drop for PoolSlot {
    fn drop(&mut self) {
        self.slots.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
pub(super) struct Registrations {
    entries: Mutex<HashMap<String, Arc<WorkspaceRegistration>>>,
    pool_slots: Arc<PoolSlots>,
}

impl SessionRegistry {
    pub(super) fn admit_materializer(
        &self,
        pool: &PgPool,
    ) -> Result<impl Send + 'static, PublishError> {
        // The per-session checkout gate serializes writers. Independent checkouts
        // share the bounded database admission pool, leaving one connection free.
        let slot = self
            .workspace_registrations
            .pool_slots
            .try_acquire(pool)
            .ok_or(PublishError::Busy)?;
        Ok(slot)
    }

    pub(super) fn existing_checkout(
        &self,
        binding: &WorkspaceBinding,
        session: &Arc<LiveSession>,
        policy: SnapshotPolicy,
    ) -> Result<bool, PublishError> {
        if session.checkout_retired() || !session.workspace_running() {
            return Err(PublishError::Unavailable);
        }
        let entries = self
            .workspace_registrations
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = entries
            .values()
            .find(|entry| Arc::ptr_eq(&entry.session, session))
        {
            if &entry.binding == binding
                && entry.is_live()
                && entry
                    .snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.policy == policy)
            {
                let checkout = entry
                    .checkout
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                drop(entries);
                return if checkout.is_some_and(|checkout| checkout.is_current()) {
                    Ok(true)
                } else {
                    Err(PublishError::Unavailable)
                };
            }
            return Err(PublishError::Unavailable);
        }
        if entries.len() >= MAX_REGISTRATIONS {
            return Err(PublishError::Limit);
        }
        Ok(false)
    }
    pub async fn publish_materialized_checkout(
        self: &Arc<Self>,
        pool: &PgPool,
        integrations: &[&str],
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        materialized: File,
    ) -> Result<(), PublishError> {
        let slot = self
            .workspace_registrations
            .pool_slots
            .try_acquire(pool)
            .ok_or(PublishError::Busy)?;
        let scope = WorkspaceScope::of(&binding);
        let Some(lease) = authorize(pool, integrations, &scope, session.id(), &binding).await?
        else {
            return Err(PublishError::WrongScope);
        };
        let registry = self.clone();
        let session = session.clone();
        crate::background::spawn(async move {
            let (result, lease, slot) = tokio::task::spawn_blocking(move || {
                (
                    registry.publish(&session, binding, &materialized),
                    lease,
                    slot,
                )
            })
            .await?;
            let released = lease.rollback().await;
            drop(slot);
            result?;
            released?;
            Ok(())
        })
        .await?
    }

    fn publish(
        &self,
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        materialized: &File,
    ) -> Result<(), PublishError> {
        let checkout = self.open_checkout(session, &binding, materialized)?;
        self.install(session, binding, checkout, &mut None)
    }

    pub(super) fn install_owned(
        &self,
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        snapshot: &mut Option<OwnedSnapshot>,
    ) -> Result<(), PublishError> {
        let materialized = snapshot.as_ref().ok_or(PublishError::Unavailable)?.file();
        let checkout = self.open_checkout(session, &binding, materialized)?;
        self.install(session, binding, checkout, snapshot)
    }

    fn open_checkout(
        &self,
        session: &Arc<LiveSession>,
        binding: &WorkspaceBinding,
        materialized: &File,
    ) -> Result<Checkout, PublishError> {
        if !self
            .get_session(session.id())
            .is_some_and(|live| Arc::ptr_eq(&live, session))
            || !session.workspace_running()
            || !session_matches(session, binding)
        {
            return Err(PublishError::WrongScope);
        }
        Ok(Checkout::open(
            self.sandboxes.root(),
            session.id(),
            &repository_directory_name(&binding.repository_slug),
            materialized,
        )?)
    }

    fn install(
        &self,
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        checkout: Checkout,
        snapshot: &mut Option<OwnedSnapshot>,
    ) -> Result<(), PublishError> {
        let key = binding.key();
        let mut entries = self
            .workspace_registrations
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if session.checkout_retired()
            || entries.contains_key(&key)
            || entries
                .values()
                .any(|entry| Arc::ptr_eq(&entry.session, session))
        {
            return Err(PublishError::Unavailable);
        }
        if entries.len() == MAX_REGISTRATIONS {
            return Err(PublishError::Limit);
        }
        entries.insert(
            key,
            Arc::new(WorkspaceRegistration {
                binding,
                session: session.clone(),
                checkout: Mutex::new(Some(Arc::new(checkout))),
                snapshot: Mutex::new(snapshot.take()),
                readers: Arc::new(Semaphore::new(READS_PER_CHECKOUT as usize)),
                pool_slots: self.workspace_registrations.pool_slots.clone(),
            }),
        );
        Ok(())
    }

    pub async fn retire_materialized_checkout(
        self: &Arc<Self>,
        session: &Arc<LiveSession>,
    ) -> Result<(), PublishError> {
        let _gate = session.checkout_gate.lock().await;
        let entry = {
            let entries = self
                .workspace_registrations
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            session.retire_checkout();
            entries
                .values()
                .find(|entry| Arc::ptr_eq(&entry.session, session))
                .cloned()
        };
        self.finish_retirement(entry).await
    }

    pub async fn retire_persisted_checkout(
        self: &Arc<Self>,
        row: &str,
        org_id: &str,
        session_id: &str,
    ) -> Result<(), PublishError> {
        let (Ok(row), Some(session)) = (Uuid::parse_str(row), self.get_session(session_id)) else {
            return Ok(());
        };
        let _gate = session.checkout_gate.lock().await;
        let entry = {
            let entries = self
                .workspace_registrations
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let registered = entries.values().find(|entry| {
                entry.binding.row_id == row
                    && entry.binding.org_id == org_id
                    && entry.session.id() == session_id
            });
            registered.map(|entry| {
                entry.session.retire_checkout();
                entry.clone()
            })
        };
        self.finish_retirement(entry).await
    }

    async fn finish_retirement(
        self: &Arc<Self>,
        entry: Option<Arc<WorkspaceRegistration>>,
    ) -> Result<(), PublishError> {
        if let Some(entry) = entry {
            let registry = self.clone();
            crate::background::spawn(async move { registry.drain_checkout(entry).await }).await??;
        }
        Ok(())
    }

    async fn drain_checkout(&self, entry: Arc<WorkspaceRegistration>) -> Result<(), PublishError> {
        let _drained = entry
            .readers
            .clone()
            .acquire_many_owned(READS_PER_CHECKOUT)
            .await
            .map_err(|_| PublishError::Unavailable)?;
        let checkout = entry
            .checkout
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(checkout);
        let snapshot = entry
            .snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let session = entry.session.clone();
        let cleanup = match tokio::task::spawn_blocking(move || {
            let stopped = session.stop_checkout();
            let removed = snapshot.map_or(Ok(()), |snapshot| snapshot.remove());
            stopped.and(removed)
        })
        .await
        {
            Ok(result) => result,
            Err(error) => Err(error.into()),
        };
        let key = entry.binding.key();
        let removed = {
            let mut entries = self
                .workspace_registrations
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if entries
                .get(&key)
                .is_some_and(|current| Arc::ptr_eq(current, &entry))
            {
                entries.remove(&key)
            } else {
                None
            }
        };
        drop(removed);
        cleanup
    }

    pub fn registered_workspace(
        &self,
        key: &str,
        scope: &WorkspaceScope,
    ) -> Option<Arc<WorkspaceRegistration>> {
        self.workspace_registrations
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .filter(|entry| scope.permits(&entry.binding))
            .cloned()
    }

    pub fn session_workspace(&self, id: &str) -> Option<Arc<WorkspaceRegistration>> {
        self.workspace_registrations
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .find(|entry| entry.session.id() == id)
            .cloned()
    }

    pub fn session_workspace_scoped(
        &self,
        id: &str,
        scope: &WorkspaceScope,
    ) -> Option<Arc<WorkspaceRegistration>> {
        self.session_workspace(id)
            .filter(|entry| scope.permits(&entry.binding))
    }

    pub fn registered_workspaces(&self, scope: &WorkspaceScope) -> Vec<Arc<WorkspaceRegistration>> {
        self.workspace_registrations
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|entry| scope.permits(&entry.binding))
            .cloned()
            .collect()
    }
}

pub(super) async fn authorize(
    pool: &PgPool,
    integrations: &[&str],
    scope: &WorkspaceScope,
    session_id: &str,
    bound: &WorkspaceBinding,
) -> Result<Option<Transaction<'static, Postgres>>, sqlx::Error> {
    if !scope.permits(bound) || integrations.is_empty() {
        return Ok(None);
    }
    let mut lease = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    let result = check_scope(&mut lease, integrations, scope, session_id, bound).await;
    if matches!(result, Ok(true)) {
        return Ok(Some(lease));
    }
    let released = lease.rollback().await;
    result?;
    released?;
    Ok(None)
}

async fn check_scope(
    lease: &mut Transaction<'static, Postgres>,
    integrations: &[&str],
    scope: &WorkspaceScope,
    session_id: &str,
    bound: &WorkspaceBinding,
) -> Result<bool, sqlx::Error> {
    sqlx::query("SELECT set_config('lock_timeout', '1s', true), set_config('statement_timeout', '2s', true)")
        .execute(&mut **lease)
        .await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT true FROM projects WHERE id = $1::uuid AND org_id = $2 FOR SHARE",
    )
    .bind(scope.project_id().to_string())
    .bind(scope.org_id())
    .fetch_optional(&mut **lease)
    .await?
    .is_none()
    {
        return Ok(false);
    }
    let found = sqlx::query_scalar::<_, bool>(SCOPED)
        .bind(bound.row_id.to_string())
        .bind(bound.link_id.to_string())
        .bind(scope.project_id().to_string())
        .bind(bound.repository_id.to_string())
        .bind(&bound.repository_slug)
        .bind(session_id)
        .bind(scope.org_id())
        .bind(&bound.owner_id)
        .bind(scope.user_id())
        .bind(integrations)
        .fetch_optional(&mut **lease)
        .await?;
    Ok(found == Some(true))
}

pub(super) async fn snapshot_supported(
    lease: &mut Transaction<'static, Postgres>,
    session: &str,
    binding: &WorkspaceBinding,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, bool>(SNAPSHOT_SUPPORTED)
        .bind(binding.project_id.to_string())
        .bind(binding.link_id.to_string())
        .bind(session)
        .fetch_optional(&mut **lease)
        .await?
        == Some(true))
}

fn session_matches(session: &LiveSession, binding: &WorkspaceBinding) -> bool {
    let state = session.state();
    session.owner_id() == binding.owner_id
        && state
            .value("factoryOrgUnresolved")
            .as_ref()
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        && matches_state(state, "factoryOrgId", &binding.org_id)
        && matches_state(state, "factoryProjectId", &binding.project_id.to_string())
        && matches_state(state, "projectRepositoryId", &binding.link_id.to_string())
}

fn matches_state(state: &super::LiveSessionState, key: &str, expected: &str) -> bool {
    state
        .value(key)
        .as_ref()
        .and_then(serde_json::Value::as_str)
        == Some(expected)
}
