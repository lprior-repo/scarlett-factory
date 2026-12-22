use std::sync::Arc;

use crate::live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore};
use crate::live_sessions::session_conversation::{
    ConversationController, ConversationLive, ThreadMetadataStore,
};
use crate::live_sessions::session_sandbox_start::{
    HostError, StartController, StartLive, StartOutcome, StartSession, start_sandbox,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::runtime::Handle;

use super::{LiveSession, SessionError, SessionRegistry, SessionSpec};

pub struct SessionHandle(Arc<LiveSession>);

impl SessionOrgStore for SessionHandle {
    type Error = HostError;

    fn read_org_state(&self) -> Result<OrgState, HostError> {
        self.0.read_org_state()
    }

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), HostError> {
        self.0.apply_org_updates(updates);
        Ok(())
    }
}

impl ConversationLive for SessionHandle {
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError> {
        self.0.merge_state(updates);
        Ok(())
    }
}

impl StartLive for SessionHandle {
    fn has_sandbox_start(&self) -> bool {
        self.0.has_sandbox_start()
    }

    fn start_sandbox(&self) -> Result<(), HostError> {
        self.0.start_sandbox()
    }
}

pub struct PgThreadMetadata {
    pool: PgPool,
    resource: Option<String>,
    handle: Handle,
}

impl ThreadMetadataStore for PgThreadMetadata {
    fn metadata(&self, thread_id: &str) -> Result<Map<String, Value>, HostError> {
        let row = self
            .handle
            .block_on(
                sqlx::query_scalar::<_, Option<Value>>(
                    r#"SELECT metadata FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#,
                )
                .bind(thread_id)
                .bind(self.resource.as_deref())
                .fetch_optional(&self.pool),
            )
            .map_err(sql_error)?
            .ok_or_else(|| HostError(format!("Thread {thread_id} not found")))?;
        Ok(match row {
            Some(Value::Object(metadata)) => metadata,
            _ => Map::new(),
        })
    }

    fn set_metadata(&self, thread_id: &str, key: &str, value: Value) -> Result<(), HostError> {
        let written = self
            .handle
            .block_on(
                sqlx::query(
                    r#"UPDATE scarlett_threads
                       SET metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object($2::text, $3::jsonb),
                           "updatedAt" = NOW(), "updatedAtZ" = NOW()
                       WHERE id = $1 AND "resourceId" = $4"#,
                )
                .bind(thread_id)
                .bind(key)
                .bind(value)
                .bind(self.resource.as_deref())
                .execute(&self.pool),
            )
            .map_err(sql_error)?;
        if written.rows_affected() == 0 {
            return Err(HostError(format!("Thread {thread_id} not found")));
        }
        Ok(())
    }
}

fn sql_error(error: sqlx::Error) -> HostError {
    HostError(error.to_string())
}

struct RegistryStartController<'a> {
    registry: &'a SessionRegistry,
    memory: Option<Result<String, HostError>>,
    threads: PgThreadMetadata,
}

impl ConversationController for RegistryStartController<'_> {
    type Live = SessionHandle;
    type Threads = PgThreadMetadata;

    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<SessionHandle, HostError> {
        let spec = SessionSpec {
            id: session.session_id.clone(),
            owner_id: session.user_id.clone(),
            resource_id: resource_id.to_owned(),
            resource_explicit: true,
            org_id: Some(session.org_id.clone()),
            thread_id: Some(session.session_id.clone()),
            project_id: session.factory_project_id.clone(),
            initial_state: Map::new(),
        };
        self.registry
            .create_session(spec)
            .map(SessionHandle)
            .map_err(|error| match error {
                SessionError::Host(host) => host,
                other => HostError(other.to_string()),
            })
    }

    fn warn(&self, message: &str, error: &str) {
        eprintln!("{message} {error}");
    }

    fn threads(&self) -> &PgThreadMetadata {
        &self.threads
    }
}

impl StartController for RegistryStartController<'_> {
    fn get_session(&self, session_id: &str) -> Result<Option<SessionHandle>, HostError> {
        Ok(self.registry.get_session(session_id).map(SessionHandle))
    }

    fn memory_resource_id(&self, _session: &StartSession) -> Result<String, HostError> {
        match &self.memory {
            Some(resolved) => resolved.clone(),
            None => Err(HostError(
                "The session's memory resource was not resolved.".to_owned(),
            )),
        }
    }

    fn log_error(&self, message: &str, session_id: &str, error: &str) {
        eprintln!("{message} sessionId={session_id} error={error}");
    }
}

pub async fn start_session_sandbox(
    registry: Arc<SessionRegistry>,
    pool: PgPool,
    memory: Option<Result<String, HostError>>,
    session: StartSession,
) -> StartOutcome {
    let threads = PgThreadMetadata {
        pool,
        resource: memory
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .cloned(),
        handle: Handle::current(),
    };
    let joined = tokio::task::spawn_blocking(move || {
        let controller = RegistryStartController {
            registry: &registry,
            memory,
            threads,
        };
        start_sandbox(&controller, &session)
    })
    .await;
    match joined {
        Ok(outcome) => outcome,
        Err(error) => StartOutcome::Failed(error.to_string()),
    }
}
