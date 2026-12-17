use std::collections::HashMap;
use std::fs::File;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use mastra_workspace::workdir::repository_directory_name;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use super::workspace_fs::{Checkout, FsError};
use super::{LiveSession, SessionRegistry};

const MAX_REGISTRATIONS: usize = 256;
const READS_PER_CHECKOUT: u32 = 2;
const MAX_POOL_LEASES: u32 = 3;
const SCOPED: &str = "SELECT true FROM source_control_sessions s \
    JOIN factory_projects p ON p.id::text = s.factory_project_id AND p.org_id = s.org_id \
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
        AND NOT (l.in_environment AND EXISTS ( \
            SELECT FROM factory_project_repositories other \
            JOIN factory_project_source_control_connections oc ON oc.id::text = other.connection_id \
            WHERE oc.factory_project_id = s.factory_project_id AND oc.integration_id = c.integration_id \
                AND other.in_environment AND other.id <> l.id \
        )) \
    FOR SHARE OF s, p, l, c, i, r";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceBinding {
    pub row_id: Uuid,
    pub link_id: Uuid,
    pub project_id: Uuid,
    pub repository_id: Uuid,
    pub repository_slug: String,
    pub org_id: String,
    pub owner_id: String,
}

impl WorkspaceBinding {
    pub fn key(&self) -> String {
        format!("mfw-{}-{}-web-factory", self.link_id, self.row_id)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("The session checkout is not owned by an active runtime session in this scope")]
    WrongScope,
    #[error("The runtime session already has a checkout or has retired")]
    Unavailable,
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
    readers: Arc<Semaphore>,
    pool_slots: Arc<PoolSlots>,
}

impl WorkspaceRegistration {
    pub fn binding(&self) -> &WorkspaceBinding {
        &self.binding
    }

    pub fn try_read(
        self: Arc<Self>,
        pool: &PgPool,
        integrations: &'static [&'static str],
        org_id: &str,
        user_id: &str,
    ) -> Result<Option<ReadEscrow>, ReadError> {
        if org_id != self.binding.org_id || integrations.is_empty() || !self.is_live() {
            return Ok(None);
        }
        let checkout = self.checkout.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(checkout) = checkout.as_ref().filter(|_| !self.session.checkout_retired()) else {
            return Ok(None);
        };
        let denied = || if user_id == self.binding.owner_id { Err(ReadError::Busy) } else { Ok(None) };
        let Ok(reader) = self.readers.clone().try_acquire_owned() else { return denied() };
        let Some(slot) = self.pool_slots.try_acquire(pool) else { return denied() };
        Ok(Some(ReadEscrow {
            checkout: checkout.clone(),
            registration: self.clone(),
            pool: pool.clone(),
            integrations,
            user_id: user_id.to_owned(),
            _slot: slot,
            _reader: reader,
        }))
    }

    fn is_live(&self) -> bool {
        !self.session.checkout_retired() && self.session.workspace_running()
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
    _slot: PoolSlot,
    _reader: OwnedSemaphorePermit,
}

impl ReadEscrow {
    pub async fn run<T: Send + 'static>(
        self,
        read: impl FnOnce(&Checkout) -> T + Send + 'static,
    ) -> Result<Option<T>, ReadError> {
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || self.run_owned(&runtime, read)).await?
    }

    fn run_owned<T>(
        self,
        runtime: &tokio::runtime::Handle,
        read: impl FnOnce(&Checkout) -> T,
    ) -> Result<Option<T>, ReadError> {
        let entry = &self.registration;
        if !entry.is_live() {
            return Ok(None);
        }
        let Some(lease) = runtime.block_on(authorize(
            &self.pool, self.integrations, &entry.binding.org_id, &self.user_id,
            entry.session.id(), &entry.binding,
        ))? else {
            return Ok(None);
        };
        let value = (entry.is_live() && self.checkout.is_current()).then(|| read(&self.checkout));
        runtime.block_on(lease.rollback())?;
        Ok(value)
    }
}

#[derive(Debug, Default)]
struct PoolSlots(AtomicU32);

impl PoolSlots {
    fn try_acquire(self: &Arc<Self>, pool: &PgPool) -> Option<PoolSlot> {
        let limit = pool.options().get_max_connections().saturating_sub(1).min(MAX_POOL_LEASES);
        self.0.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
            (used < limit).then(|| used + 1)
        }).ok()?;
        Some(PoolSlot { slots: self.clone() })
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
    pub async fn publish_materialized_checkout(
        self: &Arc<Self>,
        pool: &PgPool,
        integrations: &[&str],
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        materialized: File,
    ) -> Result<(), PublishError> {
        let slot = self.workspace_registrations.pool_slots.try_acquire(pool).ok_or(PublishError::Busy)?;
        let Some(lease) = authorize(pool, integrations, &binding.org_id, &binding.owner_id, session.id(), &binding).await? else {
            return Err(PublishError::WrongScope);
        };
        let registry = self.clone();
        let session = session.clone();
        tokio::spawn(async move {
            let (result, lease, slot) = tokio::task::spawn_blocking(move || {
                (registry.publish(&session, binding, &materialized), lease, slot)
            }).await?;
            let released = lease.rollback().await;
            drop(slot);
            result?;
            released?;
            Ok(())
        }).await?
    }

    fn publish(&self, session: &Arc<LiveSession>, binding: WorkspaceBinding, materialized: &File) -> Result<(), PublishError> {
        if !self.get_session(session.id()).is_some_and(|live| Arc::ptr_eq(&live, session))
            || !session.workspace_running()
            || !session_matches(session, &binding)
        {
            return Err(PublishError::WrongScope);
        }
        let checkout = Checkout::open(
            self.sandboxes.root(),
            session.id(),
            &repository_directory_name(&binding.repository_slug),
            materialized,
        )?;
        let key = binding.key();
        let mut entries = self.workspace_registrations.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if session.checkout_retired() || entries.contains_key(&key)
            || entries.values().any(|entry| Arc::ptr_eq(&entry.session, session))
        {
            return Err(PublishError::Unavailable);
        }
        if entries.len() == MAX_REGISTRATIONS {
            return Err(PublishError::Limit);
        }
        entries.insert(key, Arc::new(WorkspaceRegistration {
            binding,
            session: session.clone(),
            checkout: Mutex::new(Some(Arc::new(checkout))),
            readers: Arc::new(Semaphore::new(READS_PER_CHECKOUT as usize)),
            pool_slots: self.workspace_registrations.pool_slots.clone(),
        }));
        Ok(())
    }

    pub async fn retire_materialized_checkout(self: &Arc<Self>, session: &Arc<LiveSession>) -> Result<(), tokio::task::JoinError> {
        let entry = {
            let entries = self.workspace_registrations.entries.lock().unwrap_or_else(PoisonError::into_inner);
            session.retire_checkout();
            entries.values().find(|entry| Arc::ptr_eq(&entry.session, session)).cloned()
        };
        self.finish_retirement(entry).await
    }

    pub async fn retire_persisted_checkout(self: &Arc<Self>, row: &str, org_id: &str, session_id: &str) -> Result<(), tokio::task::JoinError> {
        let Ok(row) = Uuid::parse_str(row) else { return Ok(()) };
        let entry = {
            let entries = self.workspace_registrations.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let registered = entries.values().find(|entry| {
                entry.binding.row_id == row && entry.binding.org_id == org_id && entry.session.id() == session_id
            });
            registered.map(|entry| {
                entry.session.retire_checkout();
                entry.clone()
            })
        };
        self.finish_retirement(entry).await
    }

    async fn finish_retirement(self: &Arc<Self>, entry: Option<Arc<WorkspaceRegistration>>) -> Result<(), tokio::task::JoinError> {
        if let Some(entry) = entry {
            let registry = self.clone();
            tokio::spawn(async move { registry.drain_checkout(entry).await }).await?;
        }
        Ok(())
    }

    async fn drain_checkout(&self, entry: Arc<WorkspaceRegistration>) {
        let Ok(_drained) = entry.readers.clone().acquire_many_owned(READS_PER_CHECKOUT).await else {
            return;
        };
        let checkout = entry.checkout.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(checkout);
        let key = entry.binding.key();
        let removed = {
            let mut entries = self.workspace_registrations.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if entries.get(&key).is_some_and(|current| Arc::ptr_eq(current, &entry)) {
                entries.remove(&key)
            } else {
                None
            }
        };
        drop(removed);
    }

    pub fn registered_workspace(&self, key: &str) -> Option<Arc<WorkspaceRegistration>> {
        self.workspace_registrations.entries.lock().unwrap_or_else(PoisonError::into_inner).get(key).cloned()
    }

    pub fn registered_workspaces(&self) -> Vec<Arc<WorkspaceRegistration>> {
        self.workspace_registrations.entries.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }
}

async fn authorize(
    pool: &PgPool,
    integrations: &[&str],
    org_id: &str,
    user_id: &str,
    session_id: &str,
    bound: &WorkspaceBinding,
) -> Result<Option<Transaction<'static, Postgres>>, sqlx::Error> {
    if org_id != bound.org_id || integrations.is_empty() {
        return Ok(None);
    }
    let mut lease = pool.begin().await?;
    let result = check_scope(&mut lease, integrations, org_id, user_id, session_id, bound).await;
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
    org_id: &str,
    user_id: &str,
    session_id: &str,
    bound: &WorkspaceBinding,
) -> Result<bool, sqlx::Error> {
    sqlx::query("SELECT set_config('lock_timeout', '1s', true), set_config('statement_timeout', '2s', true)")
        .execute(&mut **lease)
        .await?;
    let found = sqlx::query_scalar::<_, bool>(SCOPED)
        .bind(bound.row_id.to_string())
        .bind(bound.link_id.to_string())
        .bind(bound.project_id.to_string())
        .bind(bound.repository_id.to_string())
        .bind(&bound.repository_slug)
        .bind(session_id)
        .bind(org_id)
        .bind(&bound.owner_id)
        .bind(user_id)
        .bind(integrations)
        .fetch_optional(&mut **lease)
        .await?;
    Ok(found == Some(true))
}

fn session_matches(session: &LiveSession, binding: &WorkspaceBinding) -> bool {
    let state = session.state();
    session.owner_id() == binding.owner_id
        && state.value("factoryOrgUnresolved").as_ref().and_then(serde_json::Value::as_bool) != Some(true)
        && matches_state(state, "factoryOrgId", &binding.org_id)
        && matches_state(state, "factoryProjectId", &binding.project_id.to_string())
        && matches_state(state, "projectRepositoryId", &binding.link_id.to_string())
}

fn matches_state(state: &super::LiveSessionState, key: &str, expected: &str) -> bool {
    state.value(key).as_ref().and_then(serde_json::Value::as_str) == Some(expected)
}
