use std::collections::HashMap;
use std::fs::File;
use std::sync::{Arc, Mutex, PoisonError};

use mastra_workspace::workdir::repository_directory_name;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::workspace_fs::{Checkout, FsError};
use super::{LiveSession, SessionRegistry};

const MAX_REGISTRATIONS: usize = 256;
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
    checkout: Mutex<Option<Checkout>>,
}

impl WorkspaceRegistration {
    pub fn binding(&self) -> &WorkspaceBinding {
        &self.binding
    }

    pub fn session_id(&self) -> &str {
        self.session.id()
    }

    fn with_checkout<T>(&self, use_checkout: impl FnOnce(&Checkout) -> T) -> Option<T> {
        let registered = self.checkout.lock().unwrap_or_else(PoisonError::into_inner);
        let checkout = registered.as_ref()?;
        if self.session.checkout_retired() || !self.session.workspace_running() || !self.session_matches() || !checkout.is_current() {
            return None;
        }
        Some(use_checkout(checkout))
    }

    fn session_matches(&self) -> bool {
        session_matches(&self.session, &self.binding)
    }

    pub async fn authorize(self: Arc<Self>, pool: &PgPool, integrations: &[&str], org_id: &str, user_id: &str) -> Result<Option<WorkspaceLease>, sqlx::Error> {
        let transaction = authorize(pool, integrations, org_id, user_id, self.session_id(), &self.binding).await?;
        Ok(transaction.map(|transaction| WorkspaceLease { registration: self, _transaction: transaction }))
    }
}

pub struct WorkspaceLease {
    registration: Arc<WorkspaceRegistration>,
    _transaction: Transaction<'static, Postgres>,
}

impl WorkspaceLease {
    pub fn with_checkout<T>(self, use_checkout: impl FnOnce(&Checkout) -> T) -> Option<T> {
        self.registration.with_checkout(use_checkout)
    }
}

#[derive(Debug, Default)]
pub(super) struct Registrations(Mutex<HashMap<String, Arc<WorkspaceRegistration>>>);

impl SessionRegistry {
    pub async fn publish_materialized_checkout(
        self: &Arc<Self>,
        pool: &PgPool,
        integrations: &[&str],
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        materialized: File,
    ) -> Result<(), PublishError> {
        let Some(lease) = authorize(pool, integrations, &binding.org_id, &binding.owner_id, session.id(), &binding).await? else {
            return Err(PublishError::WrongScope);
        };
        let registry = self.clone();
        let session = session.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            registry.publish(&session, binding, &materialized)
        }).await?
    }

    fn publish(&self, session: &Arc<LiveSession>, binding: WorkspaceBinding, materialized: &File) -> Result<(), PublishError> {
        if !self.get_session(session.id()).is_some_and(|live| Arc::ptr_eq(&live, session))
            || !session.workspace_running()
            || !session_matches(session, &binding)
        {
            return Err(PublishError::WrongScope);
        }
        let mut entries = self.workspace_registrations.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = binding.key();
        if session.checkout_retired() || entries.contains_key(&key)
            || entries.values().any(|entry| Arc::ptr_eq(&entry.session, session))
        {
            return Err(PublishError::Unavailable);
        }
        if entries.len() == MAX_REGISTRATIONS {
            return Err(PublishError::Limit);
        }
        let checkout = Checkout::open(
            self.sandboxes.root(),
            session.id(),
            &repository_directory_name(&binding.repository_slug),
            materialized,
        )?;
        let registration = WorkspaceRegistration {
            binding,
            session: session.clone(),
            checkout: Mutex::new(Some(checkout)),
        };
        entries.insert(key, Arc::new(registration));
        Ok(())
    }

    pub fn retire_materialized_checkout(&self, session: &Arc<LiveSession>) {
        let registered = {
            let entries = self.workspace_registrations.0.lock().unwrap_or_else(PoisonError::into_inner);
            session.retire_checkout();
            entries.iter().find_map(|(key, entry)| {
                Arc::ptr_eq(&entry.session, session).then(|| (key.clone(), entry.clone()))
            })
        };
        if let Some((key, entry)) = registered {
            *entry.checkout.lock().unwrap_or_else(PoisonError::into_inner) = None;
            let mut entries = self.workspace_registrations.0.lock().unwrap_or_else(PoisonError::into_inner);
            if entries.get(&key).is_some_and(|current| Arc::ptr_eq(current, &entry)) {
                entries.remove(&key);
            }
        }
    }

    pub fn registered_workspace(&self, key: &str) -> Option<Arc<WorkspaceRegistration>> {
        self.workspace_registrations.0.lock().unwrap_or_else(PoisonError::into_inner).get(key).cloned()
    }

    pub fn registered_workspaces(&self) -> Vec<Arc<WorkspaceRegistration>> {
        self.workspace_registrations.0.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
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
    sqlx::query("SELECT set_config('lock_timeout', '1s', true), set_config('statement_timeout', '2s', true)")
        .execute(&mut *lease)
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
        .fetch_optional(&mut *lease)
        .await?;
    Ok((found == Some(true)).then_some(lease))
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
