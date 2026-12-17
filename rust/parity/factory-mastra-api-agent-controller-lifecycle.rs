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
use super::super::factory_source_control_session_create::{
    self as source_control_sessions, NewSession, USER_SESSION_BRANCH_PREFIX,
};
use crate::units::{
    ProjectReads, factory_session_model_policy as model_context,
    factory_session_reads::{guarded_session_resource_with_live, reaches_resource},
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
    shards: [Mutex<HashMap<String, Session>>; LOCK_STRIPES],
    hash: RandomState,
    pub(in crate::units) build_model: String,
    shutdown: watch::Receiver<bool>,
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
            UPDATE mastra_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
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

    pub(super) async fn events(&mut self, pool: &PgPool) -> Result<Arc<Events>, CreateError> {
        if let Some(events) = &self.stream {
            return Ok(Arc::clone(events));
        }
        let snapshot = Snapshot::load(pool, &self.resource, &self.thread)
            .await?
            .ok_or(CreateError::Denied)?;
        let events = stream::events(snapshot);
        self.stream = Some(Arc::clone(&events));
        Ok(events)
    }
}

pub(super) struct CloneCtx {
    pub(super) resource: String,
    pub(super) bound_thread: Option<String>,
}

impl Registry {
    pub(in crate::units) fn new(shutdown: watch::Receiver<bool>) -> Self {
        let build_model = build_model();
        Self {
            shards: std::array::from_fn(|_| Mutex::new(HashMap::new())),
            hash: RandomState::new(),
            build_model,
            shutdown,
        }
    }

    pub(in crate::units) async fn resource_for(&self, session_id: &str) -> Option<String> {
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

    pub(in crate::units) async fn waiting_for_approval(&self, session_id: &str) -> bool {
        let sessions = self.shard(session_id).lock().await;
        sessions.get(session_id).is_some_and(|session| {
            session
                .hub
                .with_state(|state| state.gate_count() > 0)
                .unwrap_or(false)
        })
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
        session.events(&storage.pool).await.map(Some)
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
            r#"SELECT metadata->'currentModelId' FROM mastra_threads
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
            FROM mastra_threads active LEFT JOIN mastra_threads requested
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
        let mut sessions = self.shard(session_id).lock().await;
        let Some(session) = resume_session(&mut sessions, storage, session_id).await? else {
            return Ok(false);
        };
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

    pub(super) async fn resume(
        &self,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<Option<(String, String)>, CreateError> {
        let mut sessions = self.shard(session_id).lock().await;
        let session = resume_session(&mut sessions, storage, session_id).await?;
        Ok(session.map(|s| (s.resource.clone(), s.thread.clone())))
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
    let integrations = storage.integrations;
    let live = sessions.get(session_id);
    let resource = authorize(pool, integrations, Some(session_id), None, live)
        .await?
        .ok_or(CreateError::Denied)?;
    let candidate = if live.is_some() {
        None
    } else {
        let mut connection = pool.acquire().await?;
        let scope = Map::from_iter([("factorySessionId".to_owned(), json!(session_id))]);
        let row = match latest_thread(&mut connection, &resource, &scope).await? {
            Some(row) => Some(row),
            None => lookup_thread(&mut connection, session_id, &resource).await?,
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

struct Create<'a> {
    id: &'a str,
    resource: Option<&'a str>,
    thread: Option<&'a str>,
    tags: Map<String, Value>,
    factory_project: Option<&'a str>,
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
        let factory_project = optional_string(body, "factoryProjectId", &mut issues)
            .filter(|project| !project.is_empty());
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
            factory_project,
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
    #[error("Factory not found")]
    ProjectNotFound,
    #[error("Factory project has no source-control repository")]
    ProjectRepositoryMissing,
    #[error("Session ID conflict")]
    Conflict,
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
        CreateError::Denied
        | CreateError::ProjectNotFound
        | CreateError::ProjectRepositoryMissing => StatusCode::NOT_FOUND,
        CreateError::Conflict => StatusCode::CONFLICT,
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

#[derive(sqlx::FromRow)]
struct ProjectRepositoryLink {
    link: String,
    base_branch: String,
}

async fn associate_project(
    pool: &PgPool,
    project: &str,
    session_id: &str,
) -> Result<(), CreateError> {
    if !super::super::factory_projects::is_uuid(project)
        || project.bytes().any(|byte| byte.is_ascii_uppercase())
    {
        return Err(CreateError::ProjectNotFound);
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE id = $1::uuid AND org_id = 'local')",
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    if !exists {
        return Err(CreateError::ProjectNotFound);
    }
    let repository: Option<ProjectRepositoryLink> = sqlx::query_as(
        "SELECT r.id::text AS link, COALESCE(r.branch, sr.default_branch) AS base_branch
         FROM factory_project_repositories r
         JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id::text
         JOIN source_control_repositories sr ON sr.id::text = r.repository_id::text
             AND sr.installation_id::text = c.installation_id::text
         WHERE c.factory_project_id::text = $1
         ORDER BY r.position NULLS LAST, r.id
         LIMIT 1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let Some(repository) = repository else {
        return Err(CreateError::ProjectRepositoryMissing);
    };
    let branch = format!("{USER_SESSION_BRANCH_PREFIX}{session_id}");
    let session = NewSession {
        session_id,
        project_repository_id: &repository.link,
        factory_project_id: project,
        org_id: "local",
        user_id: "local",
        branch: &branch,
        base_branch: &repository.base_branch,
        title: None,
        visibility: "org",
    };
    match source_control_sessions::create(pool, &session, chrono::Utc::now()).await {
        Ok(_) => Ok(()),
        Err(source_control_sessions::CreateError::UniqueViolation(_)) => {
            match source_control_sessions::by_session_id(pool, session_id).await {
                Ok(Some(existing))
                    if existing.factory_project_id.as_deref() == Some(project)
                        && existing.org_id == "local"
                        && existing.user_id == "local" => Ok(()),
                Ok(_) => Err(CreateError::Conflict),
                Err(error) => Err(CreateError::Database(error)),
            }
        }
        Err(source_control_sessions::CreateError::OwnershipMismatch(_))
        | Err(source_control_sessions::CreateError::BranchHeld { .. }) => Err(CreateError::Conflict),
        Err(source_control_sessions::CreateError::Database(error)) => {
            Err(CreateError::Database(error))
        }
    }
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
    let integrations = storage.integrations;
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
    let body = body.filter(|_| super::json_request(headers));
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
    if let Some(project) = create.factory_project
        && let Err(error) = associate_project(&storage.pool, project, id).await
    {
        return error_response(error, headers);
    }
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
        None => latest_thread(&mut tx, resource, tags).await?,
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
        let mut metadata = thread_metadata(tags.clone(), "mastra-code", model);
        if live.is_some()
            || (resource != create.id && super::super::factory_projects::is_uuid(resource))
        {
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
    let metadata = thread_metadata(Map::new(), owner, &build_model());
    let mut tx = pool.begin().await?;
    insert_thread(&mut tx, Some(id), resource, metadata)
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

pub(in crate::units) async fn ensure_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
    repository: &str,
) -> Result<(), sqlx::Error> {
    let mut metadata = Map::new();
    metadata.insert("ownerId".to_owned(), json!("mastra-code"));
    metadata.insert("createdBy".to_owned(), json!("mastra-code"));
    metadata.insert("factorySessionId".to_owned(), json!(id));
    if !repository.is_empty() {
        metadata.insert("factoryProjectRepositoryId".into(), json!(repository));
    }
    let mut conn = pool.acquire().await?;
    insert_thread(&mut conn, Some(id), resource, metadata)
        .await
        .map_err(thread_error)?;
    Ok(())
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
    use super::super::test_support::{registry, storage_at};
    use super::*;

    #[tokio::test]
    async fn cold_workspace_restores_its_draft_not_another_sessions_thread()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply(include_str!("sql/web-project-source-control-fixtures.sql"))
            .await?;
        let host = "sc-fixture-session-local";
        let resource = "5c000000-0000-4000-8000-0000000000c1";
        let draft = "workspace-draft";
        ensure_thread(&storage.pool, host, resource, "").await?;
        let created = handle(
            &registry(),
            &storage,
            "code",
            Some(&json!({"sessionId":host,"threadId":draft})),
            false,
            &json_headers(),
        )
        .await;
        assert_eq!(created.status(), StatusCode::OK);
        ensure_thread(
            &storage.pool,
            "other-session-in-the-same-project",
            resource,
            "",
        )
        .await?;
        let cold = registry();
        let mut shard = cold.shard(host).lock().await;
        let resumed = resume_session(&mut shard, &storage, host)
            .await?
            .ok_or("saved draft could not be resumed")?;
        assert_eq!(resumed.resource, resource);
        assert_eq!(resumed.thread, draft);
        Ok(())
    }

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

    const DB_URL: &str = "postgres://factory@127.0.0.1:54339/scarlett_rust_parity";

    fn json_headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            "application/json".parse().expect("static header"),
        );
        headers
    }

    const PROJECT_FIRST: &str = "5c000000-0000-4000-8000-0000000000c1";
    const PROJECT_SECOND: &str = "5c000000-0000-4000-8000-0000000000c4";
    const PROJECT_FOREIGN: &str = "5c000000-0000-4000-8000-0000000000c3";
    const PROJECT_BARE: &str = "5c000000-0000-4000-8000-0000000000c2";
    const REPOSITORY_FIRST: &str = "5c000000-0000-4000-8000-0000000000e1";
    const REPOSITORY_SECOND: &str = "5c000000-0000-4000-8000-0000000000e3";

    async fn association_db() -> Result<replay_db_rs::ReplayDb, Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        crate::fresh_schema::ensure_public_schema(&mut *storage_at(&db.url()).pool.acquire().await?).await?;
        db.apply(include_str!("sql/web-project-source-control-fixtures.sql")).await?;
        Ok(db)
    }

    async fn create_with_project(
        storage: &ProjectReads,
        project: Option<&str>,
        session_id: &str,
    ) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
        ensure_thread(&storage.pool, session_id, "local", "").await?;
        let mut body = json!({
            "sessionId": session_id,
            "threadId": session_id,
            "resourceId": "local"
        });
        if let Some(project) = project {
            body["factoryProjectId"] = json!(project);
        }
        let response = handle(&registry(), storage, "code", Some(&body), false, &json_headers()).await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
        Ok((status, String::from_utf8(bytes.to_vec())?))
    }

    async fn session_count(pool: &sqlx::PgPool, session_id: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM source_control_sessions WHERE session_id = $1")
            .bind(session_id)
            .fetch_one(pool)
            .await
    }

    async fn session_rows_payload(
        storage: &ProjectReads,
        project: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let rows = crate::units::factory_session_rows::get(
            &storage.pool,
            project,
            &[],
            &["github"],
            &factory_live_sessions::live_runs::LiveRunRegistry::default(),
            &registry(),
        )
        .await?;
        match rows {
            crate::units::factory_session_rows::Read::Native(payload) => Ok(payload),
            _ => Err("expected native session rows".into()),
        }
    }

    #[tokio::test]
    async fn create_associates_session_with_project_repository() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let mut storage = storage_at(&db.url());
        storage.integrations = &["github"];
        let session_id = "assoc-durable-0001";
        let (status, _) = create_with_project(&storage, Some(PROJECT_FIRST), session_id).await?;
        assert_eq!(status, StatusCode::OK);
        let row: Option<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT factory_project_id, project_repository_id, user_id, branch, base_branch
             FROM source_control_sessions WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_optional(&storage.pool)
        .await?;
        let row = row.ok_or("missing durable session row")?;
        assert_eq!(row.0, PROJECT_FIRST);
        assert_eq!(row.1, REPOSITORY_FIRST);
        assert_eq!(row.2, "local");
        assert_eq!(row.3, format!("user/session-{session_id}"));
        assert_eq!(row.4, "main");
        let payload = session_rows_payload(&storage, PROJECT_FIRST).await?;
        assert!(payload.contains(session_id), "session missing from rows: {payload}");
        Ok(())
    }

    #[tokio::test]
    async fn create_associates_session_with_second_project_repository() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let storage = storage_at(&db.url());
        let session_id = "assoc-durable-0002";
        let (status, _) = create_with_project(&storage, Some(PROJECT_SECOND), session_id).await?;
        assert_eq!(status, StatusCode::OK);
        let row: Option<(String, String, String)> = sqlx::query_as(
            "SELECT factory_project_id, project_repository_id, base_branch
             FROM source_control_sessions WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_optional(&storage.pool)
        .await?;
        let row = row.ok_or("missing durable session row")?;
        assert_eq!(row.0, PROJECT_SECOND);
        assert_eq!(row.1, REPOSITORY_SECOND);
        assert_eq!(row.2, "develop");
        Ok(())
    }

    #[tokio::test]
    async fn session_rows_stay_scoped_to_associated_project() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let mut storage = storage_at(&db.url());
        storage.integrations = &["github"];
        let session_id = "assoc-scope-0001";
        let (status, _) = create_with_project(&storage, Some(PROJECT_FIRST), session_id).await?;
        assert_eq!(status, StatusCode::OK);
        let first = session_rows_payload(&storage, PROJECT_FIRST).await?;
        let second = session_rows_payload(&storage, PROJECT_SECOND).await?;
        assert!(first.contains(session_id), "session missing from its project rows: {first}");
        assert!(!second.contains(session_id), "session leaked into another project rows: {second}");
        Ok(())
    }

    #[tokio::test]
    async fn create_rejects_project_from_another_org() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let storage = storage_at(&db.url());
        let (status, body) = create_with_project(&storage, Some(PROJECT_FOREIGN), "assoc-foreign-0001").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("Factory not found"), "{body}");
        Ok(())
    }

    #[tokio::test]
    async fn create_rejects_malformed_project_id() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let storage = storage_at(&db.url());
        let (status, body) = create_with_project(&storage, Some("not-a-uuid"), "assoc-bad-0001").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("Factory not found"), "{body}");
        Ok(())
    }

    #[tokio::test]
    async fn create_reports_project_without_repository() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let storage = storage_at(&db.url());
        let (status, body) = create_with_project(&storage, Some(PROJECT_BARE), "assoc-bare-0001").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(
            body.contains("Factory project has no source-control repository"),
            "{body}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn repeated_create_keeps_one_association_row() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let storage = storage_at(&db.url());
        let session_id = "assoc-repeat-0001";
        let (first, _) = create_with_project(&storage, Some(PROJECT_FIRST), session_id).await?;
        let (second, _) = create_with_project(&storage, Some(PROJECT_FIRST), session_id).await?;
        assert_eq!(first, StatusCode::OK);
        assert_eq!(second, StatusCode::OK);
        assert_eq!(session_count(&storage.pool, session_id).await?, 1);
        Ok(())
    }

    #[tokio::test]
    async fn create_without_project_associates_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let db = association_db().await?;
        let storage = storage_at(&db.url());
        let session_id = "assoc-none-0001";
        let (status, _) = create_with_project(&storage, None, session_id).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(session_count(&storage.pool, session_id).await?, 0);
        Ok(())
    }


    fn is_uuid(value: &str) -> bool {
        let bytes = value.as_bytes();
        bytes.len() == 36
            && [8usize, 13, 18, 23]
                .iter()
                .all(|index| bytes[*index] == b'-')
            && bytes[14] == b'4'
            && bytes
                .iter()
                .enumerate()
                .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
    }

    fn is_timestamp(value: &str) -> bool {
        let bytes = value.as_bytes();
        (bytes.len() == 24 || bytes.len() == 20)
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[10] == b'T'
            && bytes[bytes.len() - 1] == b'Z'
            && bytes[..4].iter().all(|byte| byte.is_ascii_digit())
            && bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
            && bytes[8..10].iter().all(|byte| byte.is_ascii_digit())
            && bytes[11..13].iter().all(|byte| byte.is_ascii_digit())
            && bytes[13] == b':'
            && bytes[14..16].iter().all(|byte| byte.is_ascii_digit())
            && bytes[16] == b':'
            && bytes[17..19].iter().all(|byte| byte.is_ascii_digit())
    }

    fn normalize(value: &Value) -> Value {
        match value {
            Value::String(text) if is_uuid(text) => Value::String("<uuid>".to_owned()),
            Value::String(text) if is_timestamp(text) => Value::String("<t>".to_owned()),
            Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, item)| (key.clone(), normalize(item)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    fn storage() -> ProjectReads {
        storage_at(DB_URL)
    }

    fn pin() -> Value {
        serde_json::from_slice(include_bytes!("factory-controller-lifecycle-original.json"))
            .expect("valid capture receipts")
    }

    fn pinned_case<'a>(pin: &'a Value, name: &str) -> &'a Value {
        pin["requests"]
            .as_array()
            .expect("requests")
            .iter()
            .find(|request| request["name"] == name)
            .expect("pinned case")
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle and its exact receipts"]
    async fn replay_captured_lifecycle_receipts() {
        assert_eq!(
            std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        super::super::test_support::assert_disposable_database_url(DB_URL);
        super::super::test_support::ensure_schema().await;
        let registry = registry();
        let storage = storage();
        sqlx::query("DELETE FROM mastra_threads WHERE id LIKE 'lifecycle-%'")
            .execute(&storage.pool)
            .await
            .expect("cleanup");
        sqlx::query(
            "INSERT INTO mastra_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") \
             VALUES ('lifecycle-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now())",
        )
        .execute(&storage.pool)
        .await
        .expect("seed foreign thread");
        let pin = pin();
        let cases: &[(&str, &str, bool)] = &[
            (
                "create_explicit",
                "{\"sessionId\":\"lifecycle-host\",\"resourceId\":\"local\",\"threadId\":\"lifecycle-first\",\"tags\":{\"team\":\"synthetic\",\"currentModeId\":\"ignored\",\"ownerId\":\"ignored\"}}",
                false,
            ),
            (
                "idempotent_host",
                "{\"sessionId\":\"lifecycle-host\"}",
                false,
            ),
            (
                "switch_exact_thread",
                "{\"sessionId\":\"lifecycle-host\",\"threadId\":\"lifecycle-second\"}",
                false,
            ),
            (
                "resume_by_thread",
                "{\"sessionId\":\"lifecycle-first\"}",
                false,
            ),
            ("reuse_resource", "{\"resourceId\":\"local\"}", false),
            (
                "mismatched_resource",
                "{\"sessionId\":\"lifecycle-host\",\"resourceId\":\"foreign-synthetic\"}",
                false,
            ),
            (
                "unauthorized_explicit_resource",
                "{\"sessionId\":\"lifecycle-other\",\"resourceId\":\"foreign-synthetic\"}",
                false,
            ),
            (
                "malformed_fields",
                "{\"sessionId\":5,\"resourceId\":false,\"threadId\":[],\"tags\":{\"team\":5}}",
                false,
            ),
            (
                "body_scope_removed",
                "{\"resourceId\":\"local\",\"sessionScope\":\"retired\"}",
                false,
            ),
            ("query_scope_removed", "{\"resourceId\":\"local\"}", true),
            ("missing_ids", "{\"threadId\":\"synthetic\"}", false),
            (
                "collision_foreign_thread",
                "{\"sessionId\":\"lifecycle-collision\",\"resourceId\":\"local\",\"threadId\":\"lifecycle-foreign-thread\"}",
                false,
            ),
            (
                "session_only_new_resource",
                "{\"sessionId\":\"lifecycle-new\",\"threadId\":\"lifecycle-new-thread\"}",
                false,
            ),
            (
                "existing_own_thread_keeps_tags",
                "{\"sessionId\":\"lifecycle-host\",\"threadId\":\"lifecycle-first\",\"tags\":{\"team\":\"different\"}}",
                false,
            ),
            (
                "empty_session_id",
                "{\"sessionId\":\"\",\"resourceId\":\"local\",\"threadId\":\"lifecycle-empty-session\"}",
                false,
            ),
            (
                "empty_resource_id",
                "{\"resourceId\":\"\",\"threadId\":\"lifecycle-empty-resource\"}",
                false,
            ),
            (
                "non_object_tags",
                "{\"resourceId\":\"local\",\"tags\":[\"synthetic\"]}",
                false,
            ),
            (
                "unknown_fields",
                "{\"resourceId\":\"local\",\"ignore\":\"synthetic\"}",
                false,
            ),
            (
                "both_scopes",
                "{\"resourceId\":\"local\",\"sessionScope\":null}",
                true,
            ),
            (
                "bad_body_and_foreign_resource",
                "{\"resourceId\":\"foreign-synthetic\",\"threadId\":[]}",
                false,
            ),
        ];
        for (name, body, removed_scope) in cases {
            let expected = pinned_case(&pin, name);
            let parsed: Value = serde_json::from_str(body).expect("case body");
            let response = super::handle(
                &registry,
                &storage,
                "code",
                Some(&parsed),
                *removed_scope,
                &json_headers(),
            )
            .await;
            assert_eq!(
                u64::from(response.status().as_u16()),
                expected["status"].as_u64().expect("status"),
                "{name}"
            );
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body");
            let observed: Value = serde_json::from_slice(&bytes).expect("json response body");
            assert_eq!(normalize(&observed), normalize(&expected["body"]), "{name}");
        }
    }
}
