use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    sync::Arc,
};

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::live_sessions::session_attach::{
    self, Adjust, Attach, AttachError, AttachRequest, ThreadRow,
};
use scarlett_runtime::turn::approval_park::ApprovalHub;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{Mutex, OwnedMutexGuard, watch};

use super::stream::{self, Events, Snapshot};
use super::{controller_not_found, json_kind, native_json};
use crate::units::{
    ProjectReads, session_model_policy as model_context,
    session_reads::{
        ProjectScope, guarded_session_resource_on_for_request, reaches_resource_on_for_request,
    },
    source_control_session_create::{DraftBinding, bind_draft},
    hono_decode_component,
};

const LOCK_STRIPES: usize = 64;
pub(in crate::units) fn build_model() -> String {
    crate::catalog_environment::app_data_dir()
        .and_then(|dir| std::fs::read(dir.join("settings.json")).ok())
        .and_then(|contents| serde_json::from_slice::<Value>(&contents).ok())
        .and_then(|value| {
            value
                .pointer("/models/modeDefaults/build")?
                .as_str()
                .filter(|model| !model.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| DEFAULT_BUILD_MODEL.to_owned())
}

const DEFAULT_BUILD_MODEL: &str = "openai/gpt-5.6-sol";
const LOCAL: &str = "local";
pub(super) const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";

pub(in crate::units) struct Registry {
    shards: [Arc<Mutex<HashMap<String, Session>>>; LOCK_STRIPES],
    transitions: [Arc<Mutex<()>>; LOCK_STRIPES],
    hash: RandomState,
    pub(in crate::units) wait_owner: String,
    pub(in crate::units) build_model: String,
    shutdown: watch::Receiver<bool>,
    shutdown_sender: Option<watch::Sender<bool>>,
    #[cfg(test)]
    pub(in crate::units) signal_waiting: tokio::sync::Notify,
    #[cfg(test)]
    pub(in crate::units) signal_start_gate: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    #[cfg(test)]
    pub(in crate::units) delete_commit_gate: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
}

pub(super) struct Session {
    pub(super) resource: String,
    pub(super) thread: String,
    pub(super) tags: Map<String, Value>,
    pub(super) stream: Option<Arc<Events>>,
    pub(super) hub: Arc<ApprovalHub>,
}

pub(in crate::units) enum ModelSwitch {
    NotRunning,
    ThreadMismatch,
    Applied,
}

impl Session {
    async fn persist_model(
        &self,
        pool: &PgPool,
        model: &str,
        thinking: Option<&str>,
        stored: Option<Value>,
    ) -> Result<(), sqlx::Error> {
        let mut fields = match thinking {
            Some(level) => {
                json!({"currentModelId":model,"modelPersistenceVersion":2,"thinkingLevel":level})
            }
            None => json!({"currentModelId":model,"modelPersistenceVersion":2}),
        };
        if let Some(stored) = stored {
            fields["factoryModelSelection"] = stored;
        }
        let metadata = sqlx::query_scalar::<_, Value>(
            r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
            UPDATE scarlett_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
                THEN metadata ELSE '{}'::jsonb END)
                || $3::jsonb,
                "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
            FROM stamp WHERE id = $1 AND "resourceId" = $2 RETURNING metadata"#,
        )
        .bind(&self.thread)
        .bind(&self.resource)
        .bind(fields)
        .fetch_one(pool)
        .await?;
        if let Some(events) = &self.stream {
            let mut changed = json!({"type":"model_changed","modelId":model});
            if let Some(level) = metadata.get("thinkingLevel").and_then(Value::as_str)
                && let Some(level) = super::model::thinking_level(level)
            {
                changed["thinkingLevel"] = json!(level);
            }
            if let Some(level) = thinking {
                stream::publish_model_events(
                    events,
                    [super::model::state_changed(level, &metadata), changed],
                );
            } else {
                stream::publish_model_events(events, [changed]);
            }
        }
        Ok(())
    }

    pub(super) async fn events(
        &mut self,
        pool: &PgPool,
        session: &str,
        owner: &str,
    ) -> Result<Arc<Events>, CreateError> {
        if let Some(events) = &self.stream {
            return Ok(Arc::clone(events));
        }
        let snapshot = Snapshot::load(pool, &self.resource, &self.thread)
            .await?
            .ok_or(CreateError::Denied)?;
        let wait = super::pending::Wait::load(pool, &self.resource, &self.thread)
            .await?
            .filter(|wait| wait.session_id == session);
        let events = stream::restored_events(snapshot, wait, owner);
        self.stream = Some(Arc::clone(&events));
        Ok(events)
    }
}

pub(super) struct CloneCtx {
    pub(super) resource: String,
    pub(super) bound_thread: Option<String>,
}

impl Registry {
    #[cfg(test)]
    pub(in crate::units) fn new(shutdown: watch::Receiver<bool>) -> Self {
        Self::build(shutdown, None)
    }

    pub(in crate::units) fn with_shutdown_sender(
        shutdown: watch::Receiver<bool>,
        shutdown_sender: watch::Sender<bool>,
    ) -> Self {
        Self::build(shutdown, Some(shutdown_sender))
    }

    fn build(
        shutdown: watch::Receiver<bool>,
        shutdown_sender: Option<watch::Sender<bool>>,
    ) -> Self {
        let build_model = build_model();
        Self {
            shards: std::array::from_fn(|_| Arc::new(Mutex::new(HashMap::new()))),
            transitions: std::array::from_fn(|_| Arc::new(Mutex::new(()))),
            hash: RandomState::new(),
            wait_owner: uuid::Uuid::new_v4().to_string(),
            build_model,
            shutdown,
            shutdown_sender,
            #[cfg(test)]
            signal_waiting: Default::default(),
            #[cfg(test)]
            signal_start_gate: Mutex::new(None),
            #[cfg(test)]
            delete_commit_gate: Mutex::new(None),
        }
    }

    pub(in crate::units) async fn resource_for(&self, session_id: &str) -> Option<String> {
        self.shard(session_id)
            .lock()
            .await
            .get(session_id)
            .map(|session| session.resource.clone())
    }

    pub(in crate::units) async fn thread_for(&self, session_id: &str) -> Option<String> {
        self.shard(session_id)
            .lock()
            .await
            .get(session_id)
            .and_then(|session| (!session.thread.is_empty()).then(|| session.thread.clone()))
    }

    pub(in crate::units) async fn pending_run_tool(
        &self,
        session_id: &str,
        thread: &str,
        run: &str,
    ) -> Option<String> {
        let sessions = self.shard(session_id).lock().await;
        let session = sessions
            .get(session_id)
            .filter(|session| session.thread == thread)?;
        session
            .hub
            .with_state(|state| state.pending_tool_for(thread, run))
            .ok()
            .flatten()
    }

    pub(in crate::units) async fn waiting_for_approval(&self, session_id: &str) -> bool {
        let sessions = self.shard(session_id).lock().await;
        sessions.get(session_id).is_some_and(|session| {
            session
                .hub
                .with_state(|state| state.gate_count() > 0 || state.has_suspensions())
                .unwrap_or(false)
        })
    }

    #[cfg(test)]
    pub(super) async fn set_thread(&self, session_id: &str, thread_id: &str) -> Option<String> {
        let mut sessions = self.shard(session_id).lock().await;
        let session = sessions.get_mut(session_id)?;
        Some(std::mem::replace(&mut session.thread, thread_id.to_owned()))
    }
    pub(super) async fn set_resource(&self, session_id: &str, resource: String) -> bool {
        let mut sessions = self.shard(session_id).lock().await;
        match sessions.get_mut(session_id) {
            Some(session) => {
                if let Some(events) = session.stream.take() {
                    stream::revoke(&events);
                }
                session.resource = resource;
                session.thread.clear();
                session.hub = Arc::new(ApprovalHub::default());
                true
            }
            None => false,
        }
    }

    pub(super) async fn stream_for(&self, session_id: &str) -> Option<Arc<Events>> {
        self.shard(session_id)
            .lock()
            .await
            .get(session_id)
            .and_then(|session| session.stream.clone())
    }

    pub(super) async fn clear_thread_binding(&self, session_id: &str, thread_id: &str) -> bool {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = sessions.get_mut(session_id) else {
            return false;
        };
        if session.thread == thread_id {
            session.thread.clear();
            if let Some(events) = &session.stream {
                stream::clear_binding(events);
            }
            true
        } else {
            false
        }
    }

    pub(super) async fn resolve_clone(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        scope: Option<&ProjectScope>,
    ) -> Result<Option<CloneCtx>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session_in(&mut sessions, storage, session_id, scope).await?
        else {
            return Ok(None);
        };
        Ok(Some(CloneCtx {
            resource: session.resource.clone(),
            bound_thread: (!session.thread.is_empty()).then(|| session.thread.clone()),
        }))
    }

    pub(in crate::units) fn shutdown_receiver(&self) -> watch::Receiver<bool> {
        self.shutdown.clone()
    }

    pub(in crate::units) fn signal_shutdown(&self) {
        if let Some(sender) = &self.shutdown_sender {
            sender.send_replace(true);
        }
    }

    pub(super) async fn open_stream(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<Arc<Events>>, CreateError> {
        self.open_stream_in(storage, session_id, None).await
    }

    pub(super) async fn open_stream_in(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        scope: Option<&ProjectScope>,
    ) -> Result<Option<Arc<Events>>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session_in(&mut sessions, storage, session_id, scope).await?
        else {
            return Ok(None);
        };
        session
            .events(&storage.pool, session_id, &self.wait_owner)
            .await
            .map(Some)
    }

    pub(super) async fn session_hub(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<Arc<ApprovalHub>>, CreateError> {
        self.session_hub_in(storage, session_id, None).await
    }

    pub(super) async fn session_hub_in(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        scope: Option<&ProjectScope>,
    ) -> Result<Option<Arc<ApprovalHub>>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session_in(&mut sessions, storage, session_id, scope).await?
        else {
            return Ok(None);
        };
        Ok(Some(Arc::clone(&session.hub)))
    }

    pub(in crate::units) async fn switch_session_model(
        &self,
        pool: &PgPool,
        address: model_context::Address<'_>,
        model: &str,
        thinking: Option<&str>,
        stored: Value,
    ) -> Result<ModelSwitch, sqlx::Error> {
        let sessions = self.shard(address.session).lock().await;
        let Some(session) = sessions
            .get(address.session)
            .filter(|session| session.resource == address.resource)
        else {
            return Ok(ModelSwitch::NotRunning);
        };
        if session.thread != address.thread {
            return Ok(ModelSwitch::ThreadMismatch);
        }
        session
            .persist_model(pool, model, thinking, Some(stored))
            .await?;
        Ok(ModelSwitch::Applied)
    }

    pub(in crate::units) async fn live_model_id(
        &self,
        pool: &PgPool,
        session_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let binding = self
            .shard(session_id)
            .lock()
            .await
            .get(session_id)
            .filter(|session| !session.thread.is_empty())
            .map(|session| (session.thread.clone(), session.resource.clone()));
        let Some((thread, resource)) = binding else {
            return Ok(None);
        };
        let model = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT metadata->'currentModelId' FROM scarlett_threads
               WHERE id = $1 AND "resourceId" = $2"#,
        )
        .bind(thread)
        .bind(resource)
        .fetch_optional(pool)
        .await?;
        Ok(model.flatten().and_then(|value| match value {
            Value::String(id) if !id.is_empty() => Some(id),
            _ => None,
        }))
    }

    pub(in crate::units) async fn model_metadata(
        &self,
        pool: &PgPool,
        address: model_context::Address<'_>,
    ) -> Result<Option<Value>, sqlx::Error> {
        let sessions = self.shard(address.session).lock().await;
        let Some(session) = sessions
            .get(address.session)
            .filter(|session| session.resource == address.resource)
        else {
            return Ok(None);
        };
        sqlx::query_scalar(r#"SELECT jsonb_build_object('factoryModelSelection', requested.metadata->'factoryModelSelection',
            'currentModelId', active.metadata->'currentModelId')
            FROM scarlett_threads active LEFT JOIN scarlett_threads requested
              ON requested.id = $1 AND requested."resourceId" = active."resourceId"
            WHERE active.id = $2 AND active."resourceId" = $3"#)
            .bind(address.thread).bind(&session.thread).bind(&session.resource)
            .fetch_optional(pool).await
    }

    pub(super) async fn select_model(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        model: &str,
        thinking: Option<&str>,
    ) -> Result<bool, CreateError> {
        self.select_model_in(storage, session_id, model, thinking, None)
            .await
    }

    pub(super) async fn select_model_in(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        model: &str,
        thinking: Option<&str>,
        scope: Option<&ProjectScope>,
    ) -> Result<bool, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session_in(&mut sessions, storage, session_id, scope).await?
        else {
            return Ok(false);
        };
        if model.contains('/') {
            let address = model_context::Address {
                session: session_id,
                resource: &session.resource,
                thread: &session.thread,
            };
            let policy =
                model_context::resolve(&storage.pool, LOCAL, address, storage.integrations)
                    .await?
                    .ok_or(CreateError::Denied)?;
            match crate::units::model_preferences::session_model_chat_route(
                storage, &policy, model,
            )
            .await
            .map_err(CreateError::Database)?
            {
                Ok(()) => {}
                Err(reason) => return Err(CreateError::UnsupportedChatRoute(reason)),
            }
        }
        session
            .persist_model(
                &storage.pool,
                model,
                thinking,
                Some(json!({"kind":"model"})),
            )
            .await
            .map_err(|error| match error {
                sqlx::Error::RowNotFound => CreateError::Denied,
                error => CreateError::Database(error),
            })?;
        Ok(true)
    }

    pub(in crate::units) async fn prepare_thread_binding(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        resource: &str,
        thread_id: &str,
        connection: &mut PgConnection,
    ) -> Result<PreparedBinding, CreateError> {
        self.prepare_thread_binding_in(storage, session_id, resource, thread_id, connection, None)
            .await
    }

    pub(in crate::units) async fn prepare_thread_binding_in(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        resource: &str,
        thread_id: &str,
        connection: &mut PgConnection,
        scope: Option<&ProjectScope>,
    ) -> Result<PreparedBinding, CreateError> {
        let sessions = Arc::clone(&self.shards[self.shard_index(session_id)])
            .lock_owned()
            .await;
        let live = sessions.get(session_id);
        let authorized = authorize_on(
            connection,
            storage.integrations,
            Some(session_id),
            Some(resource),
            live.map(|session| session.resource.as_str()),
            scope,
        )
        .await?
        .is_some_and(|authorized| authorized == resource);
        if !authorized {
            return Err(CreateError::Denied);
        }

        let (current_thread, cold_session): (String, bool) = if let Some(session) = live {
            (session.thread.clone(), false)
        } else {
            let tags = Map::from_iter([("factorySessionId".to_owned(), json!(session_id))]);
            let row = match latest_thread(connection, resource, &tags, scope).await? {
                Some(row) => Some(row),
                None => lookup_thread(connection, session_id, resource, scope).await?,
            };
            let Some(row) = row.filter(|row| row.resource_id == resource) else {
                return Err(CreateError::Denied);
            };
            (row.id, true)
        };
        if !current_thread.is_empty() {
            lookup_thread(connection, &current_thread, resource, scope)
                .await?
                .filter(|row| row.resource_id == resource)
                .filter(|row| {
                    !row.metadata
                        .get("forkedSubagent")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        && row
                            .metadata
                            .get("factorySessionId")
                            .and_then(Value::as_str)
                            .is_none_or(|owner| owner == session_id)
                })
                .ok_or(CreateError::Denied)?;
            model_context::check_authority_on(
                connection,
                LOCAL,
                model_context::Address {
                    session: session_id,
                    resource,
                    thread: &current_thread,
                },
                storage.integrations,
            )
            .await??;
        }
        let target = lookup_thread(connection, thread_id, resource, scope)
            .await?
            .filter(|row| row.resource_id == resource)
            .filter(|row| {
                !row.metadata
                    .get("forkedSubagent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    && row
                        .metadata
                        .get("factorySessionId")
                        .and_then(Value::as_str)
                        .is_none_or(|owner| owner == session_id)
            })
            .ok_or_else(|| CreateError::ForeignThread(thread_id.to_owned()))?;
        model_context::check_authority_on(
            connection,
            LOCAL,
            model_context::Address {
                session: session_id,
                resource,
                thread: thread_id,
            },
            storage.integrations,
        )
        .await??;
        let events = live.and_then(|session| session.stream.clone());
        let snapshot = events.as_ref().map(|_| {
            let mut snapshot = Snapshot::new(Some(&Value::Object(target.metadata)));
            snapshot.binding = Some((resource.to_owned(), thread_id.to_owned()));
            snapshot
        });
        let current_tags = live.map_or_else(Map::new, |session| session.tags.clone());
        Ok(PreparedBinding {
            sessions,
            session_id: session_id.to_owned(),
            resource: resource.to_owned(),
            target_thread: thread_id.to_owned(),
            previous_thread: Some(current_thread),
            cold_session,
            current_tags,
            events,
            snapshot,
        })
    }

    pub(super) async fn resume(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<(String, String)>, CreateError> {
        self.resume_in(storage, session_id, None).await
    }

    pub(super) async fn resume_in(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        scope: Option<&ProjectScope>,
    ) -> Result<Option<(String, String)>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let session = resume_session_in(&mut sessions, storage, session_id, scope).await?;
        Ok(session.map(|s| (s.resource.clone(), s.thread.clone())))
    }

    pub(super) fn wait_binding(&self, session_id: &str) -> Arc<Mutex<HashMap<String, Session>>> {
        Arc::clone(&self.shards[self.shard_index(session_id)])
    }

    pub(super) fn shard(&self, session_id: &str) -> &Mutex<HashMap<String, Session>> {
        &self.shards[self.shard_index(session_id)]
    }

    fn shard_index(&self, session_id: &str) -> usize {
        (self.hash.hash_one(session_id) % LOCK_STRIPES as u64) as usize
    }

    pub(in crate::units) async fn transition_guard(&self, session_id: &str) -> OwnedMutexGuard<()> {
        let index = (self.hash.hash_one(session_id) % LOCK_STRIPES as u64) as usize;
        Arc::clone(&self.transitions[index]).lock_owned().await
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct SignalBinding {
    pub(super) resource: String,
    pub(super) thread: String,
}

impl SignalBinding {
    fn from_session(session: &Session) -> Self {
        Self {
            resource: session.resource.clone(),
            thread: session.thread.clone(),
        }
    }

    pub(super) fn matches(&self, session: &Session) -> bool {
        self.resource == session.resource && self.thread == session.thread
    }
}

pub(super) enum SignalBindingState {
    Ready(SignalBinding),
    Missing,
    Changed,
}

pub(super) async fn prepare_signal_binding_in(
    registry: &Registry,
    storage: &ProjectReads,
    session_id: &str,
    expected: Option<&SignalBinding>,
    scope: Option<&ProjectScope>,
) -> Result<SignalBindingState, CreateError> {
    let foreign: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM source_control_sessions
        WHERE session_id=$1 AND (org_id IS DISTINCT FROM $2 OR user_id IS DISTINCT FROM $2))",
    )
    .bind(session_id)
    .bind(LOCAL)
    .fetch_one(&storage.pool)
    .await?;
    if foreign {
        return Ok(SignalBindingState::Missing);
    }
    let (live, has_events) = {
        let sessions = registry.shard(session_id).lock().await;
        let session = sessions.get(session_id);
        (
            session.map(SignalBinding::from_session),
            session.is_some_and(|s| s.stream.is_some()),
        )
    };
    if expected.is_some_and(|expected| live.as_ref() != Some(expected)) {
        return Ok(if live.is_some() {
            SignalBindingState::Changed
        } else {
            SignalBindingState::Missing
        });
    }
    let recovering = live.is_none();
    let Some(binding) =
        resolve_binding_for(storage, session_id, live, TurnIdentity::local(), scope).await?
    else {
        return Ok(SignalBindingState::Missing);
    };
    if expected.is_some_and(|expected| expected != &binding) {
        return Ok(SignalBindingState::Changed);
    }
    let events = if has_events {
        None
    } else {
        let snapshot = Snapshot::load(&storage.pool, &binding.resource, &binding.thread)
            .await?
            .ok_or(CreateError::Denied)?;
        let wait = super::pending::Wait::load(&storage.pool, &binding.resource, &binding.thread)
            .await?
            .filter(|wait| wait.session_id == session_id);
        Some(stream::restored_events(
            snapshot,
            wait,
            &registry.wait_owner,
        ))
    };
    let mut sessions = registry.shard(session_id).lock().await;
    if let Some(session) = sessions.get_mut(session_id) {
        if !binding.matches(session) {
            return Ok(SignalBindingState::Changed);
        }
        if session.stream.is_none() {
            session.stream = events;
        }
    } else if let Some(events) = events.filter(|_| recovering) {
        let hub = Arc::new(ApprovalHub::default());
        super::turn::tool_grants::restore(&storage.pool, &hub, &binding.resource, &binding.thread)
            .await
            .map_err(CreateError::Database)?;
        sessions.insert(
            session_id.to_owned(),
            Session {
                resource: binding.resource.clone(),
                thread: binding.thread.clone(),
                tags: Map::new(),
                stream: Some(events),
                hub,
            },
        );
    } else {
        return Ok(SignalBindingState::Missing);
    }
    Ok(SignalBindingState::Ready(binding))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::units) enum TurnAccess {
    Controller,
    RunApiInteractive,
    ExperimentTrial,
}

#[derive(Clone, Copy)]
pub(in crate::units) struct TurnIdentity<'a> {
    pub(in crate::units) org: &'a str,
    pub(in crate::units) principal: &'a str,
    pub(in crate::units) project: &'a str,
    pub(in crate::units) access: TurnAccess,
    pub(in crate::units) run: Option<ulid::Ulid>,
}

impl<'a> TurnIdentity<'a> {
    pub(in crate::units) const fn local() -> Self {
        Self {
            org: LOCAL,
            principal: LOCAL,
            project: LOCAL,
            access: TurnAccess::Controller,
            run: None,
        }
    }
}

async fn resolve_binding_for(
    storage: &ProjectReads,
    session_id: &str,
    live: Option<SignalBinding>,
    identity: TurnIdentity<'_>,
    scope: Option<&ProjectScope>,
) -> Result<Option<SignalBinding>, CreateError> {
    let pool = &storage.pool;
    let integrations = storage.integrations;
    let controller = identity.access == TurnAccess::Controller;
    let resource = if controller {
        authorize(
            pool,
            integrations,
            Some(session_id),
            None,
            live.as_ref().map(|b| b.resource.as_str()),
            scope,
        )
        .await?
        .ok_or(CreateError::Denied)?
    } else {
        let project = sqlx::query_scalar::<_, String>(
            "SELECT id::text FROM projects WHERE org_id=$1 AND id::text=$2",
        )
        .bind(identity.org)
        .bind(identity.project)
        .fetch_optional(pool)
        .await?
        .ok_or(CreateError::Denied)?;
        if live
            .as_ref()
            .is_some_and(|binding| binding.resource != project)
        {
            return Err(CreateError::Denied);
        }
        project
    };
    let live_thread = live.is_some();
    let thread = match live {
        Some(binding) => binding.thread,
        None => {
            let mut connection = pool.acquire().await?;
            let tags = Map::from_iter([("factorySessionId".to_owned(), json!(session_id))]);
            let row = match latest_thread(&mut connection, &resource, &tags, scope).await? {
                Some(row) => Some(row),
                None => lookup_thread(&mut connection, session_id, &resource, scope).await?,
            };
            let Some(row) = row else { return Ok(None) };
            if row.resource_id != resource {
                return Err(CreateError::Denied);
            }
            row.id
        }
    };
    if !controller && (thread != session_id || resource != identity.project) {
        return Err(CreateError::Denied);
    }
    if let Some(scope) = scope.filter(|_| live_thread)
        && !crate::units::session_reads::thread_row_in(pool, &thread, scope)
            .await?
            .is_some_and(|row| row.resource_id.as_deref() == Some(resource.as_str()))
    {
        return Err(CreateError::Denied);
    }
    let ownership = match identity.access {
        TurnAccess::Controller => model_context::BindingOwnership::WorkItem,
        TurnAccess::RunApiInteractive => model_context::BindingOwnership::RunApiInteractive,
        TurnAccess::ExperimentTrial => model_context::BindingOwnership::ExperimentTrial,
    };
    model_context::check_run_api_authority_for(
        pool,
        identity.org,
        identity.principal,
        model_context::Address { session: session_id, resource: &resource, thread: &thread },
        integrations,
        ownership,
    )
    .await??;
    Ok(Some(SignalBinding { resource, thread }))
}

pub(super) async fn resume_session<'a>(
    sessions: &'a mut HashMap<String, Session>,
    storage: &ProjectReads,
    session_id: &str,
) -> Result<Option<&'a mut Session>, CreateError> {
    resume_bound_session(sessions, storage, session_id, TurnIdentity::local(), None).await
}

pub(super) async fn resume_session_in<'a>(
    sessions: &'a mut HashMap<String, Session>,
    storage: &ProjectReads,
    session_id: &str,
    scope: Option<&ProjectScope>,
) -> Result<Option<&'a mut Session>, CreateError> {
    resume_bound_session(sessions, storage, session_id, TurnIdentity::local(), scope).await
}

pub(in crate::units) async fn resume_session_for<'a>(
    sessions: &'a mut HashMap<String, Session>,
    storage: &ProjectReads,
    session_id: &str,
    identity: TurnIdentity<'_>,
) -> Result<Option<&'a mut Session>, CreateError> {
    let scope = if identity.access == TurnAccess::Controller && identity.project != LOCAL {
        let project = uuid::Uuid::parse_str(identity.project).map_err(|_| CreateError::Denied)?;
        Some(ProjectScope::new(identity.org, project))
    } else {
        None
    };
    resume_bound_session(sessions, storage, session_id, identity, scope.as_ref()).await
}

async fn resume_bound_session<'a>(
    sessions: &'a mut HashMap<String, Session>,
    storage: &ProjectReads,
    session_id: &str,
    identity: TurnIdentity<'_>,
    scope: Option<&ProjectScope>,
) -> Result<Option<&'a mut Session>, CreateError> {
    let live = sessions.get(session_id).map(SignalBinding::from_session);
    let Some(SignalBinding { resource, thread }) =
        resolve_binding_for(storage, session_id, live, identity, scope).await?
    else {
        return Ok(None);
    };
    if !sessions.contains_key(session_id) {
        let hub = Arc::new(ApprovalHub::default());
        super::turn::tool_grants::restore(&storage.pool, &hub, &resource, &thread)
            .await
            .map_err(CreateError::Database)?;
        sessions.insert(
            session_id.to_owned(),
            Session {
                resource,
                thread,
                tags: Map::new(),
                stream: None,
                hub,
            },
        );
    }
    Ok(sessions.get_mut(session_id))
}

struct Create<'a> {
    id: &'a str,
    resource: Option<&'a str>,
    thread: Option<&'a str>,
    factory_project: Option<&'a str>,
    work_item: Option<&'a str>,
    tags: Map<String, Value>,
}

impl<'a> Create<'a> {
    fn parse(body: Option<&'a Value>) -> Result<Self, Vec<Value>> {
        let Some(Value::Object(body)) = body else {
            return Err(vec![type_issue("root", "object", body)]);
        };
        let mut issues = Vec::new();
        let resource = optional_string(body, "resourceId", &mut issues);
        let session = optional_string(body, "sessionId", &mut issues);
        if body.contains_key("sessionScope") {
            issues.push(json!({"field":"sessionScope","message":REMOVED_SCOPE}));
        }
        let mut tags = Map::new();
        match body.get("tags") {
            Some(Value::Object(fields)) => {
                for (key, value) in fields {
                    if !value.is_string() {
                        issues.push(type_issue(&format!("tags.{key}"), "string", Some(value)));
                    } else if !super::threads::reserved(key) && super::threads::safe_key(key) {
                        tags.insert(key.clone(), value.clone());
                    }
                }
            }
            Some(other) => issues.push(type_issue("tags", "record", Some(other))),
            None => {}
        }
        let thread = optional_string(body, "threadId", &mut issues).filter(|id| !id.is_empty());
        let factory_project = optional_string(body, "factoryProjectId", &mut issues);
        let work_item = optional_string(body, "factoryWorkItemId", &mut issues);
        if work_item.is_some() && factory_project.is_none() {
            issues.push(json!({"field":"factoryProjectId","message":"Required for a card draft"}));
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        let id = session.or(resource).ok_or_else(|| {
            vec![json!({
                "field":"root","message":"resourceId or sessionId is required"
            })]
        })?;
        Ok(Self {
            id,
            resource,
            thread,
            factory_project,
            work_item,
            tags,
        })
    }
}

fn optional_string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
    issues: &mut Vec<Value>,
) -> Option<&'a str> {
    let value = body.get(field)?;
    match value.as_str() {
        Some(text) => Some(text),
        None => {
            issues.push(type_issue(field, "string", Some(value)));
            None
        }
    }
}

fn type_issue(field: &str, expected: &str, value: Option<&Value>) -> Value {
    let received = value.map_or("undefined", json_kind);
    json!({"field":field,"message":format!("Invalid input: expected {expected}, received {received}")})
}

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum CreateError {
    #[error("Session not found")]
    Denied,
    #[error("Selected model has no verified controller chat route: {0}")]
    UnsupportedChatRoute(&'static str),
    #[error("Thread not found: {0}")]
    ForeignThread(String),
    #[error("Session {0} belongs to another resource")]
    ResourceChanged(String),
    #[error("Factory not found")]
    ProjectNotFound,
    #[error("Factory project has no source-control repository")]
    ProjectRepositoryMissing,
    #[error("Session ID conflict")]
    Conflict,
    #[error("Invalid sessionId for a project draft")]
    InvalidDraftSessionId,
    #[error(transparent)]
    Policy(#[from] model_context::PolicyDenial),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl CreateError {
    pub(super) fn stream_response(self, headers: &HeaderMap) -> Response {
        let (status, message) = match self {
            Self::Denied => (StatusCode::NOT_FOUND, "Session not found".to_owned()),
            Self::Database(_) => {
                tracing::error!(%self, "controller stream storage failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "error streaming controller session".to_owned(),
                )
            }
            _ => (StatusCode::INTERNAL_SERVER_ERROR, self.to_string()),
        };
        native_json(status, json!({"error":message}), headers)
    }
}

impl From<AttachError> for CreateError {
    fn from(error: AttachError) -> Self {
        match error {
            AttachError::ThreadNotFound { thread_id } => Self::ForeignThread(thread_id),
            AttachError::SessionOtherResource { session_id } => Self::ResourceChanged(session_id),
            AttachError::SessionNotStarted { .. } => Self::Denied,
        }
    }
}

pub(super) enum BindOutcome {
    Bound {
        events: Option<Arc<Events>>,
    },
    Switched {
        previous: String,
        events: Option<Arc<Events>>,
    },
}

pub(in crate::units) struct PreparedBinding {
    sessions: OwnedMutexGuard<HashMap<String, Session>>,
    session_id: String,
    resource: String,
    target_thread: String,
    previous_thread: Option<String>,
    cold_session: bool,
    current_tags: Map<String, Value>,
    events: Option<Arc<Events>>,
    snapshot: Option<Snapshot>,
}

impl PreparedBinding {
    pub(in crate::units) fn previous_thread(&self) -> Option<&str> {
        self.previous_thread.as_deref()
    }

    pub(in crate::units) async fn commit_with<F>(
        self,
        pool: &sqlx::PgPool,
        mut transaction: sqlx::Transaction<'static, sqlx::Postgres>,
        after_finalize: F,
    ) -> Result<(), sqlx::Error>
    where
        F: FnOnce(BindOutcome) + Send + 'static,
    {
        let pool = pool.clone();
        let task = scarlett_runtime::background::spawn(async move {
            if let Some(previous) = self
                .previous_thread
                .as_deref()
                .filter(|thread| *thread != self.target_thread)
            {
                sqlx::query("DELETE FROM public.controller_pending_invocations WHERE session_id=$1 AND thread_id=$2")
                    .bind(&self.session_id).bind(previous).execute(&mut *transaction).await?;
            }
            transaction.commit().await?;
            let hub = Arc::new(ApprovalHub::default());
            super::turn::tool_grants::restore(&pool, &hub, &self.resource, &self.target_thread)
                .await?;
            after_finalize(self.finalize(hub));
            Ok::<_, sqlx::Error>(())
        });
        match task.await {
            Ok(result) => result,
            Err(error) => Err(sqlx::Error::Protocol(error.to_string())),
        }
    }

    fn finalize(mut self, hub: Arc<ApprovalHub>) -> BindOutcome {
        if self.cold_session {
            self.sessions.insert(
                self.session_id.clone(),
                Session {
                    resource: self.resource.clone(),
                    thread: self.target_thread.clone(),
                    tags: std::mem::take(&mut self.current_tags),
                    stream: None,
                    hub,
                },
            );
            return BindOutcome::Bound { events: None };
        }
        let previous = self.previous_thread.take().unwrap_or_default();
        if previous == self.target_thread {
            return BindOutcome::Bound {
                events: self.events.clone(),
            };
        }
        if let (Some(events), Some(snapshot)) = (&self.events, self.snapshot.take()) {
            stream::rebind(events, snapshot);
        }
        if let Some(session) = self.sessions.get_mut(&self.session_id) {
            if let Err(error) =
                session
                    .hub
                    .cancel(&scarlett_runtime::turn::approval_park::GateScope {
                        thread: scarlett_runtime::turn::approval_park::Field::Is(&previous),
                        ..Default::default()
                    })
            {
                tracing::error!(%error, "closing switched controller wait failed");
            }
            session.thread.clone_from(&self.target_thread);
            session.hub = hub;
        }
        BindOutcome::Switched {
            previous,
            events: self.events.clone(),
        }
    }
}

fn error_response(error: CreateError, headers: &HeaderMap) -> Response {
    let status = match &error {
        CreateError::Denied
        | CreateError::ProjectNotFound
        | CreateError::ProjectRepositoryMissing => StatusCode::NOT_FOUND,
        CreateError::Conflict => StatusCode::CONFLICT,
        CreateError::InvalidDraftSessionId => StatusCode::BAD_REQUEST,
        CreateError::UnsupportedChatRoute(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let message = match error {
        CreateError::Database(_) => {
            tracing::error!(%error, "controller session storage failed");
            "error creating controller session".to_owned()
        }
        _ => error.to_string(),
    };
    native_json(status, json!({"error":message}), headers)
}

#[cfg(test)]
pub(in crate::units) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    body: Option<&Value>,
    removed_scope: bool,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let auth = crate::units::request_auth::RequestAuth {
        org_id: LOCAL.to_owned(), user_id: LOCAL.to_owned(), project_id: None,
    };
    handle_as(registry, storage, controller, body, removed_scope, headers, scope, &auth, None).await
}

pub(in crate::units) async fn handle_as(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    body: Option<&Value>,
    removed_scope: bool,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
    auth: &crate::units::request_auth::RequestAuth,
    principal: Option<&crate::units::contract::ApiPrincipal>,
) -> Response {
    if removed_scope {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{"field":"sessionScope","message":REMOVED_SCOPE}]
            }),
            headers,
        );
    }
    let body = body.filter(|_| super::json_request(headers));
    let create = match Create::parse(body) {
        Ok(create) => create,
        Err(issues) => return super::invalid_body_response(issues, headers),
    };
    let draft_scope = match create.factory_project {
        Some(project) => {
            let Ok(project_id) = uuid::Uuid::parse_str(project) else {
                return error_response(CreateError::ProjectNotFound, headers);
            };
            if scope.is_some_and(|scope| scope.project_id() != project_id)
                || principal.is_some_and(|principal| !principal.allows_project(project_id))
            {
                return error_response(CreateError::ProjectNotFound, headers);
            }
            Some(ProjectScope::new(&auth.org_id, project_id))
        }
        None => None,
    };
    let scope = draft_scope.as_ref().or(scope);
    let requested_resource = create.resource.filter(|resource| !resource.is_empty());
    let addressed = (!create.id.is_empty())
        .then_some(create.id)
        .or(requested_resource);
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let binding_key = create.id;
    let integrations = storage.integrations;
    let _transition = registry.transition_guard(binding_key).await;
    let (mut sessions, resolved) = loop {
        let live_resource = {
            let sessions = registry.shard(binding_key).lock().await;
            (addressed == Some(binding_key))
                .then(|| sessions.get(binding_key))
                .flatten()
                .map(|session| session.resource.clone())
        };
        let resolved = if let (Some(scope), Some(id)) = (scope, addressed) {
            match authorize_scoped_create(
                &storage.pool,
                integrations,
                id,
                requested_resource,
                live_resource.as_deref(),
                scope,
                &auth.user_id,
                create.factory_project.is_some(),
            )
            .await
            {
                Ok(resolved) => resolved,
                Err(error) => return error_response(error, headers),
            }
        } else {
            match authorize(
                &storage.pool, integrations, addressed, requested_resource, live_resource.as_deref(), scope,
            ).await {
                Ok(resolved) => resolved,
                Err(error) => return error_response(error, headers),
            }
        };
        let sessions = registry.shard(binding_key).lock().await;
        let current_resource = (addressed == Some(binding_key))
            .then(|| sessions.get(binding_key))
            .flatten()
            .map(|session| session.resource.clone());
        if current_resource == live_resource {
            break (sessions, resolved);
        }
        drop(sessions);
    };
    let id = create.id;
    let live = sessions.get(id);
    let resource = create.resource
        .or_else(|| live.map(|session| session.resource.as_str()))
        .or(resolved.as_deref())
        .unwrap_or_else(|| create.factory_project.map_or(id, |_| auth.user_id.as_str()));
    if let Some(project) = create.factory_project
        && resource != auth.user_id && resource != project
    {
        return error_response(CreateError::Denied, headers);
    }
    let thread = match attach(
        &storage.pool,
        &create,
        live,
        resource,
        &registry.build_model,
        integrations,
        scope,
        auth,
    )
    .await
    {
        Ok(thread) => thread,
        Err(error) => return error_response(error, headers),
    };
    let body =
        json!({"controllerId":"code","sessionId":id,"resourceId":resource,"threadId":thread});
    let hub = Arc::new(ApprovalHub::default());
    if let Err(error) =
        super::turn::tool_grants::restore(&storage.pool, &hub, resource, &thread).await
    {
        return error_response(CreateError::Database(error), headers);
    }
    if let Some(resource) = live.is_none().then(|| resource.to_owned()) {
        sessions.insert(
            id.to_owned(),
            Session {
                resource,
                thread,
                tags: create.tags,
                stream: None,
                hub,
            },
        );
    } else if let Some(session) = sessions.get_mut(id) {
        if session.thread != thread {
            if let Err(error) =
                super::pending::close(&storage.pool, id, &session.thread, None).await
            {
                return error_response(error.into(), headers);
            }
            if let Err(error) =
                session
                    .hub
                    .cancel(&scarlett_runtime::turn::approval_park::GateScope {
                        thread: scarlett_runtime::turn::approval_park::Field::Is(&session.thread),
                        ..Default::default()
                    })
            {
                tracing::error!(%error, "closing switched controller wait failed");
            }
        }
        if session.thread != thread
            && let Some(events) = &session.stream
        {
            match Snapshot::load(&storage.pool, &session.resource, &thread).await {
                Ok(Some(snapshot)) => stream::rebind(events, snapshot),
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "controller stream thread rebind failed"),
            }
        }
        session.thread = thread;
        session.hub = hub;
    }
    native_json(StatusCode::OK, body, headers)
}

async fn authorize(
    pool: &PgPool,
    integrations: &[&str],
    addressed: Option<&str>,
    resource: Option<&str>,
    live: Option<&str>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, CreateError> {
    let resolved = match addressed {
        Some(id) => Some(
            crate::units::session_reads::guarded_session_resource_for_request(
                pool,
                id,
                integrations,
                live,
                scope,
            )
            .await?
            .ok_or(CreateError::Denied)?,
        ),
        None => None,
    };
    if let Some(resource) = resource
        && !crate::units::session_reads::reaches_resource_for_request(
            pool,
            resource,
            integrations,
            scope,
        )
        .await?
    {
        return Err(CreateError::Denied);
    }
    Ok(resolved)
}

async fn authorize_scoped_create(
    pool: &PgPool,
    integrations: &[&str],
    session: &str,
    requested: Option<&str>,
    live: Option<&str>,
    scope: &ProjectScope,
    principal: &str,
    bind_project: bool,
) -> Result<Option<String>, CreateError> {
    use crate::units::session_reads::{guarded_session_resource_for_request, session_scope_allows};

    if !session_scope_allows(pool, session, scope, principal).await? {
        return Err(CreateError::Denied);
    }
    if bind_project {
        return Ok(None);
    }
    let personal_attachment = live.is_none() && requested == Some(LOCAL) && principal == LOCAL;
    if let Some(resource) =
        guarded_session_resource_for_request(pool, session, integrations, live, Some(scope)).await?
    {
        if requested.is_some_and(|target| target != resource) && !personal_attachment {
            return Err(CreateError::Denied);
        }
        return Ok(Some(resource));
    }
    if personal_attachment {
        return Ok(None);
    }
    Err(CreateError::Denied)
}

async fn authorize_on(
    connection: &mut PgConnection,
    integrations: &[&str],
    addressed: Option<&str>,
    resource: Option<&str>,
    live: Option<&str>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, CreateError> {
    let resolved = match addressed {
        Some(id) => Some(
            guarded_session_resource_on_for_request(connection, id, integrations, live, scope)
                .await?
                .ok_or(CreateError::Denied)?,
        ),
        None => None,
    };
    if let Some(resource) = resource
        && !reaches_resource_on_for_request(connection, resource, integrations, scope).await?
    {
        return Err(CreateError::Denied);
    }
    Ok(resolved)
}

async fn attach(
    pool: &PgPool,
    create: &Create<'_>,
    live: Option<&Session>,
    resource: &str,
    model: &str,
    integrations: &[&str],
    scope: Option<&ProjectScope>,
    auth: &crate::units::request_auth::RequestAuth,
) -> Result<String, CreateError> {
    if let Some(session) = live {
        session_attach::check_session_resource(&session.resource, create.id, Some(resource))?;
    }
    let mut tx = pool.begin().await?;
    if let Some(project) = create.factory_project {
        match bind_draft(&mut tx, &auth.org_id, &auth.user_id, project, create.id, integrations).await? {
            DraftBinding::Bound => {}
            DraftBinding::ProjectNotFound => return Err(CreateError::ProjectNotFound),
            DraftBinding::RepositoryMissing => return Err(CreateError::ProjectRepositoryMissing),
            DraftBinding::Conflict => return Err(CreateError::Conflict),
            DraftBinding::InvalidSessionId => return Err(CreateError::InvalidDraftSessionId),
        }
    }
    let thread = attach_thread(&mut tx, create, live, resource, model, scope, auth).await?;
    if create.factory_project.is_some()
        || (live.is_none() && !create.id.is_empty() && !resource.is_empty())
    {
        model_context::check_authority_for_on(
            &mut tx,
            &auth.org_id,
            &auth.user_id,
            model_context::Address {
                session: create.id,
                resource,
                thread: &thread,
            },
            integrations,
        )
        .await??;
    }
    tx.commit().await?;
    Ok(thread)
}

async fn attach_thread(
    conn: &mut PgConnection,
    create: &Create<'_>,
    live: Option<&Session>,
    resource: &str,
    model: &str,
    scope: Option<&ProjectScope>,
    auth: &crate::units::request_auth::RequestAuth,
) -> Result<String, CreateError> {
    let tags = live.map_or(&create.tags, |session| &session.tags);
    let requested = create
        .thread
        .or_else(|| (live.is_none() && create.factory_project.is_some()).then_some(create.id));
    let lookup = requested.or_else(|| live.map(|session| session.thread.as_str()));
    let candidate = match lookup {
        Some(thread) => lookup_thread(conn, thread, resource, scope).await?,
        None => latest_thread(conn, resource, tags, scope).await?,
    };
    if let Some(item) = create.work_item {
        let found = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM factory_work_items
             WHERE org_id = $3 AND factory_project_id = $1 AND id::text = $2 FOR SHARE",
        )
        .bind(create.factory_project)
        .bind(item)
        .bind(&auth.org_id)
        .fetch_optional(&mut *conn)
        .await?;
        if found.is_none() {
            return Err(CreateError::Denied);
        }
        if let Some(row) = &candidate
            && (row
                .metadata
                .get("factoryWorkItemId")
                .and_then(Value::as_str)
                != Some(item)
                || row.metadata.get("factorySessionId").and_then(Value::as_str) != Some(create.id))
        {
            return Err(CreateError::Conflict);
        }
    }
    if let Some(row) = candidate.as_ref().filter(|_| scope.is_some())
        && row.metadata.get("factorySessionId").and_then(Value::as_str)
            .is_some_and(|session| session != create.id)
    {
        return Err(CreateError::Denied);
    }
    let (thread, create_thread) = plan_thread(candidate, requested, live, resource)?;
    if !create_thread {
        return thread.ok_or(CreateError::Denied);
    }
    let owner = if create.factory_project.is_none() && auth.org_id == LOCAL && auth.user_id == LOCAL {
        "scarlett-code"
    } else {
        &auth.user_id
    };
    let mut metadata = thread_metadata(tags.clone(), owner, model);
    if let Some(item) = create.work_item {
        metadata.insert("factoryWorkItemId".to_owned(), json!(item));
    }
    if scope.is_some()
        || live.is_some()
        || create.factory_project.is_some()
        || super::super::projects::is_uuid(resource)
    {
        metadata.insert("factorySessionId".to_owned(), json!(create.id));
    }
    insert_thread(conn, thread.as_deref(), resource, metadata, scope).await
}

fn plan_thread(
    candidate: Option<ThreadRow>,
    requested: Option<&str>,
    live: Option<&Session>,
    resource: &str,
) -> Result<(Option<String>, bool), CreateError> {
    let candidates = candidate.as_slice();
    let request = AttachRequest {
        thread_id: requested,
        create_initial_thread: true,
        resume_only: false,
        scope: &[],
    };
    Ok(match live {
        Some(session) => {
            match session_attach::plan_existing(
                candidates,
                resource,
                Some(&session.thread),
                request,
            )? {
                Adjust::Keep => {
                    if !candidate
                        .as_ref()
                        .is_some_and(|row| row.resource_id == resource)
                    {
                        return Err(CreateError::ForeignThread(session.thread.clone()));
                    }
                    (Some(session.thread.clone()), false)
                }
                Adjust::Switch { thread_id } => (Some(thread_id), false),
                Adjust::Create { thread_id } => (thread_id, true),
            }
        }
        None => match session_attach::plan_fresh(candidates, resource, request)? {
            Attach::Bind { thread_id } => (Some(thread_id), false),
            Attach::Create { thread_id } => (thread_id, true),
            Attach::Unbound => return Err(CreateError::Denied),
        },
    })
}

#[path = "controller-thread-storage.rs"]
mod thread_storage;
use thread_storage::{insert_thread, latest_thread, lookup_thread};

pub(in crate::units) fn thread_scope_predicate(org: &str, project: &str) -> String {
    thread_storage::THREAD_SCOPE_PREDICATE
        .replace("{org}", org)
        .replace("{project}", project)
}

fn thread_metadata(mut tags: Map<String, Value>, owner: &str, model: &str) -> Map<String, Value> {
    tags.insert("ownerId".into(), json!(owner));
    tags.insert("createdBy".into(), json!(owner));
    tags.insert("currentModeId".into(), json!("build"));
    tags.insert("currentModelId".into(), json!(model));
    tags.insert("modelPersistenceVersion".into(), json!(2));
    tags
}

pub(in crate::units) async fn open_sandbox_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
    owner: &str,
) -> Result<(), sqlx::Error> {
    open_sandbox_thread_in(pool, id, resource, owner, None).await
}

pub(in crate::units) async fn open_sandbox_thread_in(
    pool: &PgPool,
    id: &str,
    resource: &str,
    owner: &str,
    scope: Option<&ProjectScope>,
) -> Result<(), sqlx::Error> {
    let mut metadata = thread_metadata(Map::new(), owner, &build_model());
    metadata.insert("factorySessionId".to_owned(), json!(id));
    let mut tx = pool.begin().await?;
    insert_thread(&mut tx, Some(id), resource, metadata, scope)
        .await
        .map_err(thread_error)?;
    sqlx::query(super::permissions_write::HYDRATE_THRESHOLDS_SQL)
        .bind(id)
        .bind(resource)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

fn thread_error(error: CreateError) -> sqlx::Error {
    match error {
        CreateError::Database(e) => e,
        other => sqlx::Error::Protocol(other.to_string()),
    }
}

pub(in crate::units) async fn bind_run_api_session(
    pool: &PgPool,
    org: &str,
    principal: &str,
    project: &str,
    session: &str,
    provider: &str,
    model: &str,
) -> Result<(), CreateError> {
    let selected = format!("{provider}/{model}");
    bind_scoped_turn(pool, org, principal, project, session, Some(&selected), "run_api").await
}

pub(in crate::units) async fn bind_experiment_trial(
    pool: &PgPool,
    identity: TurnIdentity<'_>,
    session: &str,
    model: Option<&str>,
) -> Result<(), CreateError> {
    bind_scoped_turn(pool, identity.org, identity.principal, identity.project, session, model, "experiment_trial").await
}

async fn bind_scoped_turn(
    pool: &PgPool,
    org: &str,
    principal: &str,
    project: &str,
    session: &str,
    model: Option<&str>,
    binding_role: &str,
) -> Result<(), CreateError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(session)
        .execute(&mut *tx)
        .await?;
    let project_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE org_id=$1 AND id::text=$2)",
    )
    .bind(org)
    .bind(project)
    .fetch_one(&mut *tx)
    .await?;
    if !project_exists {
        return Err(CreateError::ProjectNotFound);
    }
    let existing = sqlx::query_as::<_, (String, Option<Value>)>(
        "SELECT \"resourceId\", metadata FROM scarlett_threads WHERE id=$1 FOR UPDATE",
    )
    .bind(session)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((resource, metadata)) = existing {
        let metadata = metadata.unwrap_or_else(|| Value::Object(Map::new()));
        if resource != project
            || metadata["ownerId"].as_str() != Some(principal)
            || metadata["factorySessionId"].as_str() != Some(session)
        {
            return Err(CreateError::ForeignThread(session.to_owned()));
        }
    } else {
        let mut metadata = thread_metadata(Map::new(), principal, model.map_or("", |value| value));
        metadata.insert("factorySessionId".to_owned(), json!(session));
        if model.is_some() {
            metadata.insert("factoryModelSelection".to_owned(), json!({"kind":"model"}));
        }
        let project_scope = uuid::Uuid::parse_str(project)
            .map(|project_id| ProjectScope::new(org, project_id))
            .map_err(|_| CreateError::ProjectNotFound)?;
        insert_thread(&mut tx, Some(session), project, metadata, Some(&project_scope))
            .await
            .map_err(thread_error)?;
        if binding_role == "run_api" {
            sqlx::query(super::permissions_write::HYDRATE_THRESHOLDS_SQL)
                .bind(session)
                .bind(project)
                .execute(&mut *tx)
                .await?;
        }
    }
    let bindings = sqlx::query_as::<
        _,
        (
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        ),
    >(
        "SELECT id::text, org_id, factory_project_id, work_item_id, role, thread_id, \
         resource_id, session_id, status FROM factory_run_bindings \
         WHERE session_id=$1 OR thread_id=$1 FOR UPDATE",
    )
    .bind(session)
    .fetch_all(&mut *tx)
    .await?;
    if bindings.is_empty() {
        sqlx::query(
            "INSERT INTO factory_run_bindings \
             (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at) \
             VALUES (gen_random_uuid(),$1,$2,$3,$4,$3,$2,$3,'', 'active',now())",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .bind(binding_role)
        .execute(&mut *tx)
        .await?;
    } else if bindings.len() != 1
        || bindings[0].1 != org
        || bindings[0].2 != project
        || bindings[0].3 != session
        || bindings[0].4 != binding_role
        || bindings[0].5 != session
        || bindings[0].6 != project
        || bindings[0].7 != session
        || bindings[0].8 != "active"
    {
        return Err(CreateError::Conflict);
    }
    tx.commit().await?;
    Ok(())
}

pub(in crate::units) async fn ensure_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
    repository: &str,
) -> Result<(), sqlx::Error> {
    ensure_thread_on(&mut *pool.acquire().await?, id, resource, repository, "scarlett-code", None).await
}

pub(in crate::units) async fn ensure_thread_on(
    conn: &mut PgConnection,
    id: &str,
    resource: &str,
    repository: &str,
    owner: &str,
    scope: Option<&ProjectScope>,
) -> Result<(), sqlx::Error> {
    let mut metadata = Map::new();
    metadata.insert("ownerId".to_owned(), json!(owner));
    metadata.insert("createdBy".to_owned(), json!(owner));
    metadata.insert("factorySessionId".to_owned(), json!(id));
    if !repository.is_empty() {
        metadata.insert("factoryProjectRepositoryId".into(), json!(repository));
    }
    insert_thread(conn, Some(id), resource, metadata, scope)
        .await
        .map_err(thread_error)?;
    Ok(())
}

#[cfg(test)]
#[path = "controller-draft-project-tests.rs"]
mod draft_project_tests;

#[cfg(test)]
#[path = "controller-lifecycle-tests.rs"]
mod tests;
