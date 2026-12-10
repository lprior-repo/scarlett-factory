use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    sync::Arc,
};

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use factory_live_sessions::session_attach::{
    self, Adjust, Attach, AttachError, AttachRequest, ThreadRow,
};
use factory_turn::approval_park::ApprovalHub;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{Mutex, watch};

use super::stream::{self, Events, Snapshot};
use super::{controller_not_found, json_kind, native_json};
use crate::units::{
    ProjectReads, factory_session_model_policy as model_context,
    factory_session_reads::{guarded_session_resource_with_live, reaches_resource},
    hono_decode_component,
};

const LOCK_STRIPES: usize = 64;
const DEFAULT_BUILD_MODEL: &str = "openai/gpt-5.6-sol";
const LOCAL: &str = "local";
pub(super) const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";

pub(in crate::units) struct Registry {
    shards: [Mutex<HashMap<String, Session>>; LOCK_STRIPES],
    hash: RandomState,
    pub(super) build_model: String,
    shutdown: watch::Receiver<bool>,
}

pub(super) struct Session {
    pub(super) resource: String,
    pub(super) thread: String,
    pub(super) tags: Map<String, Value>,
    pub(super) stream: Option<Arc<Events>>,
    pub(super) hub: Arc<ApprovalHub>,
}

pub(super) struct CloneCtx {
    pub(super) resource: String,
    pub(super) bound_thread: Option<String>,
}

impl Registry {
    pub(in crate::units) fn new(shutdown: watch::Receiver<bool>) -> Self {
        let build_model = crate::catalog_environment::app_data_dir()
            .and_then(|dir| std::fs::read(dir.join("settings.json")).ok())
            .and_then(|contents| serde_json::from_slice::<Value>(&contents).ok())
            .and_then(|value| {
                value
                    .pointer("/models/modeDefaults/build")?
                    .as_str()
                    .filter(|model| !model.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| DEFAULT_BUILD_MODEL.to_owned());
        Self {
            shards: std::array::from_fn(|_| Mutex::new(HashMap::new())),
            hash: RandomState::new(),
            build_model,
            shutdown,
        }
    }

    pub(super) async fn resource_for(&self, session_id: &str) -> Option<String> {
        self.shard(session_id)
            .lock()
            .await
            .get(session_id)
            .map(|session| session.resource.clone())
    }

    pub(super) async fn thread_for(&self, session_id: &str) -> Option<String> {
        self.shard(session_id)
            .lock()
            .await
            .get(session_id)
            .and_then(|session| (!session.thread.is_empty()).then(|| session.thread.clone()))
    }

    pub(super) async fn set_thread(&self, session_id: &str, thread_id: &str) -> Option<String> {
        let mut sessions = self.shard(session_id).lock().await;
        let session = sessions.get_mut(session_id)?;
        Some(std::mem::replace(&mut session.thread, thread_id.to_owned()))
    }
    pub(super) async fn set_resource(&self, session_id: &str, resource: String) -> bool {
        let mut sessions = self.shard(session_id).lock().await;
        match sessions.get_mut(session_id) {
            Some(session) => {
                session.resource = resource;
                session.thread.clear();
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
            true
        } else {
            false
        }
    }

    pub(super) async fn resolve_clone(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<CloneCtx>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session(&mut sessions, storage, session_id).await? else {
            return Ok(None);
        };
        Ok(Some(CloneCtx {
            resource: session.resource.clone(),
            bound_thread: (!session.thread.is_empty()).then(|| session.thread.clone()),
        }))
    }

    pub(super) fn shutdown_receiver(&self) -> watch::Receiver<bool> {
        self.shutdown.clone()
    }

    pub(super) async fn open_stream(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<Arc<Events>>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session(&mut sessions, storage, session_id).await? else {
            return Ok(None);
        };
        if let Some(events) = &session.stream {
            return Ok(Some(Arc::clone(events)));
        }
        let snapshot = Snapshot::load(&storage.pool, &session.resource, &session.thread)
            .await?
            .ok_or(CreateError::Denied)?;
        let events = stream::events(snapshot);
        session.stream = Some(Arc::clone(&events));
        Ok(Some(events))
    }

    pub(super) async fn session_hub(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<Arc<ApprovalHub>>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session(&mut sessions, storage, session_id).await? else {
            return Ok(None);
        };
        Ok(Some(Arc::clone(&session.hub)))
    }

    pub(in crate::units) async fn open_conversation(
        &self,
        pool: &PgPool,
        session_id: &str,
        resource: &str,
        metadata: Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        if self.resource_for(session_id).await.is_some() {
            return Ok(());
        }
        let mut connection = pool.acquire().await?;
        insert_thread(&mut connection, Some(session_id), resource, metadata)
            .await
            .map(|_| ())
            .map_err(|error| match error {
                CreateError::Database(error) => error,
                other => sqlx::Error::Protocol(other.to_string()),
            })
    }

    pub(in crate::units) fn build_model(&self) -> &str {
        &self.build_model
    }

    pub(in crate::units) async fn parked_hub(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<Arc<ApprovalHub>>, sqlx::Error> {
        match self.session_hub(storage, session_id).await {
            Ok(hub) => Ok(hub),
            Err(CreateError::Database(error)) => Err(error),
            Err(_) => Ok(None),
        }
    }

    pub(super) async fn select_model(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        model: &str,
        thinking: Option<&str>,
    ) -> Result<bool, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session(&mut sessions, storage, session_id).await? else {
            return Ok(false);
        };
        let fields = match thinking {
            Some(level) => {
                json!({"currentModelId":model,"modelPersistenceVersion":2,"thinkingLevel":level})
            }
            None => json!({"currentModelId":model,"modelPersistenceVersion":2}),
        };
        let metadata = sqlx::query_scalar::<_, Value>(
            r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
            UPDATE mastra_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
                THEN metadata ELSE '{}'::jsonb END)
                || $3::jsonb,
                "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
            FROM stamp WHERE id = $1 AND "resourceId" = $2 RETURNING metadata"#,
        )
        .bind(&session.thread)
        .bind(&session.resource)
        .bind(fields)
        .fetch_optional(&storage.pool)
        .await?
        .ok_or(CreateError::Denied)?;
        if let Some(events) = &session.stream {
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
        Ok(true)
    }

    pub(super) async fn bind_thread(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        thread: &str,
    ) -> Result<BindOutcome, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session(&mut sessions, storage, session_id).await? else {
            return Ok(BindOutcome::NotStarted);
        };
        if session.thread == thread {
            return Ok(BindOutcome::Bound {
                resource: session.resource.clone(),
                events: session.stream.clone(),
            });
        }
        let owned = sqlx::query_scalar::<_, String>(
            r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#,
        )
        .bind(thread)
        .fetch_optional(&storage.pool)
        .await?;
        if !matches!(&owned, Some(row) if *row == session.resource) {
            return Err(CreateError::ForeignThread(thread.to_owned()));
        }
        let previous = std::mem::replace(&mut session.thread, thread.to_owned());
        if let Some(events) = &session.stream {
            match Snapshot::load(&storage.pool, &session.resource, thread).await {
                Ok(Some(snapshot)) => stream::rebind(events, snapshot),
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "controller stream thread rebind failed"),
            }
        }
        Ok(BindOutcome::Switched {
            resource: session.resource.clone(),
            previous,
            events: session.stream.clone(),
        })
    }

    pub(super) fn shard(&self, session_id: &str) -> &Mutex<HashMap<String, Session>> {
        let index = (self.hash.hash_one(session_id) % LOCK_STRIPES as u64) as usize;
        &self.shards[index]
    }
}

pub(super) async fn resume_session<'a>(
    sessions: &'a mut HashMap<String, Session>,
    storage: &ProjectReads,
    session_id: &str,
) -> Result<Option<&'a mut Session>, CreateError> {
    let pool = &storage.pool;
    let integrations = integrations(storage);
    let live = sessions.get(session_id);
    let resource = authorize(pool, integrations, Some(session_id), None, live)
        .await?
        .ok_or(CreateError::Denied)?;
    let candidate = if live.is_some() {
        None
    } else {
        let mut connection = pool.acquire().await?;
        let row = match lookup_thread(&mut connection, session_id, &resource).await? {
            Some(row) => Some(row),
            None => latest_thread(&mut connection, &resource, &Map::new()).await?,
        };
        let Some(row) = row else { return Ok(None) };
        if row.resource_id != resource {
            return Err(CreateError::Denied);
        }
        Some(row.id)
    };
    let thread = live
        .map(|session| session.thread.as_str())
        .or(candidate.as_deref())
        .ok_or(CreateError::Denied)?;
    model_context::check_authority(
        pool,
        LOCAL,
        model_context::Address {
            session: session_id,
            resource: &resource,
            thread,
        },
        integrations,
    )
    .await??;
    if let Some(thread) = candidate {
        sessions.insert(
            session_id.to_owned(),
            Session {
                resource,
                thread,
                tags: Map::new(),
                stream: None,
                hub: Arc::new(ApprovalHub::default()),
            },
        );
    }
    Ok(sessions.get_mut(session_id))
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"]
    } else {
        &["github"]
    }
}

struct Create<'a> {
    id: &'a str,
    resource: Option<&'a str>,
    thread: Option<&'a str>,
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
pub(super) enum CreateError {
    #[error("Session not found")]
    Denied,
    #[error("Thread not found: {0}")]
    ForeignThread(String),
    #[error("Session {0} belongs to another resource")]
    ResourceChanged(String),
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
    NotStarted,
    Bound {
        resource: String,
        events: Option<Arc<Events>>,
    },
    Switched {
        resource: String,
        previous: String,
        events: Option<Arc<Events>>,
    },
}

fn error_response(error: CreateError, headers: &HeaderMap) -> Response {
    let status = match &error {
        CreateError::Denied => StatusCode::NOT_FOUND,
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

fn body_field<'a>(body: Option<&'a Value>, field: &str) -> Option<&'a str> {
    body?.get(field)?.as_str().filter(|text| !text.is_empty())
}

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    body: Option<&Value>,
    removed_scope: bool,
    headers: &HeaderMap,
) -> Response {
    let requested_resource = body_field(body, "resourceId");
    let addressed = body_field(body, "sessionId").or(requested_resource);
    let controller = hono_decode_component(controller);
    let integrations = integrations(storage);
    let binding_key = body
        .and_then(|body| body.get("sessionId"))
        .and_then(Value::as_str)
        .or(requested_resource)
        .unwrap_or_default();
    let mut sessions = registry.shard(binding_key).lock().await;
    let resolved = match authorize(
        &storage.pool,
        integrations,
        addressed,
        requested_resource,
        (controller == "code" && addressed == Some(binding_key))
            .then(|| sessions.get(binding_key))
            .flatten(),
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(error) => return error_response(error, headers),
    };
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
    let create = match Create::parse(body) {
        Ok(create) => create,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                headers,
            );
        }
    };
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let id = create.id;
    let live = sessions.get(id);
    let resource = create
        .resource
        .or_else(|| live.map(|session| session.resource.as_str()))
        .or(resolved.as_deref())
        .unwrap_or(id);
    let thread = match attach(
        &storage.pool,
        &create,
        live,
        resource,
        &registry.build_model,
        integrations,
    )
    .await
    {
        Ok(thread) => thread,
        Err(error) => return error_response(error, headers),
    };
    let body =
        json!({"controllerId":"code","sessionId":id,"resourceId":resource,"threadId":thread});
    if let Some(resource) = live.is_none().then(|| resource.to_owned()) {
        sessions.insert(
            id.to_owned(),
            Session {
                resource,
                thread,
                tags: create.tags,
                stream: None,
                hub: Arc::new(ApprovalHub::default()),
            },
        );
    } else if let Some(session) = sessions.get_mut(id) {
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
    }
    native_json(StatusCode::OK, body, headers)
}

async fn authorize(
    pool: &PgPool,
    integrations: &[&str],
    addressed: Option<&str>,
    resource: Option<&str>,
    live: Option<&Session>,
) -> Result<Option<String>, CreateError> {
    let resolved = match addressed {
        Some(id) => Some(
            guarded_session_resource_with_live(
                pool,
                id,
                integrations,
                live.map(|session| session.resource.as_str()),
            )
            .await?
            .ok_or(CreateError::Denied)?,
        ),
        None => None,
    };
    if let Some(resource) = resource
        && !reaches_resource(pool, resource, integrations).await?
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
) -> Result<String, CreateError> {
    if let Some(session) = live {
        session_attach::check_session_resource(&session.resource, create.id, create.resource)?;
    }
    let tags = live.map_or(&create.tags, |session| &session.tags);
    let mut tx = pool.begin().await?;
    let lookup = create
        .thread
        .or_else(|| live.map(|session| session.thread.as_str()));
    let candidate = match lookup {
        Some(thread) => lookup_thread(&mut tx, thread, resource).await?,
        None => match lookup_thread(&mut tx, create.id, resource).await? {
            Some(row) => Some(row),
            None => latest_thread(&mut tx, resource, tags).await?,
        },
    };
    let candidates = candidate.as_slice();
    let (thread, create_thread) = match live {
        Some(session) => {
            let request = AttachRequest {
                thread_id: create.thread,
                create_initial_thread: true,
                resume_only: false,
                scope: &[],
            };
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
        None => {
            let request = AttachRequest {
                thread_id: create.thread,
                create_initial_thread: true,
                resume_only: false,
                scope: &[],
            };
            match session_attach::plan_fresh(candidates, resource, request)? {
                Attach::Bind { thread_id } => (Some(thread_id), false),
                Attach::Create { thread_id } => (thread_id, true),
                Attach::Unbound => return Err(CreateError::Denied),
            }
        }
    };
    let thread = if create_thread {
        let mut metadata = tags.clone();
        metadata.insert("ownerId".to_owned(), json!("mastra-code"));
        metadata.insert("createdBy".to_owned(), json!("mastra-code"));
        metadata.insert("currentModeId".to_owned(), json!("build"));
        metadata.insert("currentModelId".to_owned(), json!(model));
        metadata.insert("modelPersistenceVersion".to_owned(), json!(2));
        if live.is_some() {
            metadata.insert("factorySessionId".to_owned(), json!(create.id));
        }
        insert_thread(&mut tx, thread.as_deref(), resource, metadata).await?
    } else {
        thread.ok_or(CreateError::Denied)?
    };
    tx.commit().await?;
    if live.is_none() && !create.id.is_empty() && !resource.is_empty() {
        model_context::check_authority(
            pool,
            LOCAL,
            model_context::Address {
                session: create.id,
                resource,
                thread: &thread,
            },
            integrations,
        )
        .await??;
    }
    Ok(thread)
}

#[derive(sqlx::FromRow)]
struct StoredThread {
    id: String,
    resource_id: String,
    metadata: Option<Value>,
    updated_at_ms: i64,
}

impl From<StoredThread> for ThreadRow {
    fn from(row: StoredThread) -> Self {
        let metadata = match row.metadata {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        Self {
            id: row.id,
            resource_id: row.resource_id,
            metadata,
            updated_at_ms: row.updated_at_ms,
        }
    }
}

async fn lookup_thread(
    conn: &mut PgConnection,
    thread: &str,
    resource: &str,
) -> Result<Option<ThreadRow>, sqlx::Error> {
    sqlx::query_as::<_, StoredThread>(r#"SELECT id, "resourceId" AS resource_id,
        CASE WHEN "resourceId" = $2 THEN metadata ELSE NULL END AS metadata,
        CAST(EXTRACT(EPOCH FROM date_trunc('milliseconds', COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC'))) * 1000 AS bigint) AS updated_at_ms
        FROM mastra_threads WHERE id = $1 FOR SHARE"#)
        .bind(thread).bind(resource).fetch_optional(conn).await.map(|row| row.map(ThreadRow::from))
}

async fn latest_thread(
    conn: &mut PgConnection,
    resource: &str,
    scope: &Map<String, Value>,
) -> Result<Option<ThreadRow>, sqlx::Error> {
    sqlx::query_as::<_, StoredThread>(r#"SELECT id, "resourceId" AS resource_id, metadata,
        CAST(EXTRACT(EPOCH FROM date_trunc('milliseconds', COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC'))) * 1000 AS bigint) AS updated_at_ms
        FROM mastra_threads WHERE "resourceId" = $1
        AND COALESCE(metadata, '{}'::jsonb) @> $2::jsonb
        AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
        ORDER BY "updatedAt" DESC, id DESC LIMIT 1 FOR SHARE"#)
        .bind(resource).bind(sqlx::types::Json(scope)).fetch_optional(conn).await.map(|row| row.map(ThreadRow::from))
}

async fn insert_thread(
    conn: &mut PgConnection,
    thread: Option<&str>,
    resource: &str,
    metadata: Map<String, Value>,
) -> Result<String, CreateError> {
    let inserted = sqlx::query_scalar::<_, String>(r#"WITH stamp AS (
        SELECT date_trunc('milliseconds', clock_timestamp()) AS at
    ) INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        SELECT COALESCE($1, gen_random_uuid()::text), $2, '', $3, at AT TIME ZONE 'UTC', at AT TIME ZONE 'UTC', at, at
        FROM stamp ON CONFLICT (id) DO NOTHING RETURNING id"#)
        .bind(thread).bind(resource).bind(Value::Object(metadata)).fetch_optional(&mut *conn).await?;
    if let Some(id) = inserted {
        return Ok(id);
    }
    let Some(id) = thread else {
        return Err(CreateError::Database(sqlx::Error::RowNotFound));
    };
    match lookup_thread(conn, id, resource).await? {
        Some(row) if row.resource_id == resource => Ok(row.id),
        _ => Err(CreateError::ForeignThread(id.to_owned())),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clear_thread_binding_and_stream_track_live_session() {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        let registry = Registry::new(receiver);
        assert!(registry.stream_for("td-glm-live").await.is_none());
        assert!(
            !registry
                .clear_thread_binding("td-glm-live", "td-glm-live")
                .await
        );
        registry.shard("td-glm-live").lock().await.insert(
            "td-glm-live".to_owned(),
            Session {
                resource: "local".to_owned(),
                thread: "td-glm-live".to_owned(),
                tags: Map::new(),
                stream: None,
                hub: Arc::new(ApprovalHub::default()),
            },
        );
        assert_eq!(
            registry.thread_for("td-glm-live").await.as_deref(),
            Some("td-glm-live")
        );
        assert!(registry.stream_for("td-glm-live").await.is_none());
        assert!(
            !registry
                .clear_thread_binding("td-glm-live", "td-glm-other")
                .await
        );
        assert!(
            registry
                .clear_thread_binding("td-glm-live", "td-glm-live")
                .await
        );
        assert!(registry.thread_for("td-glm-live").await.is_none());
        assert!(
            !registry
                .clear_thread_binding("td-glm-live", "td-glm-live")
                .await
        );
    }

    #[tokio::test]
    async fn set_resource_clears_live_thread_and_ignores_unknown_sessions() {
        let (shutdown, receiver) = watch::channel(false);
        drop(shutdown);
        let registry = Registry::new(receiver);
        registry.shard("session").lock().await.insert(
            "session".to_owned(),
            Session {
                resource: "old".to_owned(),
                thread: "thread".to_owned(),
                tags: Map::<String, Value>::new(),
                stream: None,
                hub: Arc::new(ApprovalHub::default()),
            },
        );
        assert!(registry.set_resource("session", "new".to_owned()).await);
        assert_eq!(
            registry.resource_for("session").await.as_deref(),
            Some("new")
        );
        assert_eq!(registry.thread_for("session").await, None);
        assert!(!registry.set_resource("missing", "new".to_owned()).await);
    }

    #[tokio::test]
    async fn set_thread_returns_previous_and_rebinds() {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        let registry = Registry::new(receiver);
        let session = "thread-switch-unit-session";
        registry.shard(session).lock().await.insert(
            session.to_owned(),
            Session {
                resource: LOCAL.to_owned(),
                thread: "previous-thread".to_owned(),
                tags: Map::new(),
                stream: None,
                hub: Arc::new(ApprovalHub::default()),
            },
        );
        assert_eq!(
            registry.set_thread(session, "next-thread").await.as_deref(),
            Some("previous-thread")
        );
        assert_eq!(
            registry.thread_for(session).await.as_deref(),
            Some("next-thread")
        );
        assert!(
            registry
                .set_thread("absent-session", "next-thread")
                .await
                .is_none()
        );
    }
}
