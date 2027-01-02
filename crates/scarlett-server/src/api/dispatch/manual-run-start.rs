use std::sync::Arc;

use chrono::{SecondsFormat, SubsecRound as _, Utc};
use scarlett_runtime::adapters::work_plan_admission;
use scarlett_runtime::session_runtime::{SessionError, SessionRegistry};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, types::Json};

use super::ProjectReads;
use super::contract::{ProjectScope, agent_api::stored_scope::StoredScope};
use super::decision_kickoff::{DecisionRegistration, commit_registration};
use super::feed_events::{Feed, bump_board_version};
use super::factory_run_start_session::{self, CreateSession};
use super::agent_generate::queue_reserved;
use super::session_repository::RunCard;
use super::work_item_parent::{self, Relation};
use super::work_item_patch_store::{normalize_split_older_review, older_review_in_use};
use super::work_item_split_migration::insert_split_card;

const TARGET_INSTRUCTION: &str = "Target repository: ";
const UNNAMED_INSTRUCTION: &str = "This card names no repository.";

#[derive(Debug, thiserror::Error)]
pub(super) enum ControllerError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("session {0} is not live")]
    NotLive(String),
}

pub(super) trait RunStartController {
    async fn thread_resource(
        &self,
        thread_id: &str,
        scope: &StoredScope,
    ) -> Result<Option<Option<String>>, ControllerError>;
    async fn opened_resource(&self, session: &str, scope: &StoredScope, owner: &str) -> Result<Option<String>, ControllerError>;
    async fn create_session(
        &self,
        request: &CreateSession<'_>,
    ) -> Result<Vec<String>, ControllerError>;
    async fn set_state(
        &self,
        session: &str,
        state: Map<String, Value>,
    ) -> Result<(), ControllerError>;
    async fn set_tool_policy(
        &self,
        session: &str,
        tool: &str,
        policy: &str,
    ) -> Result<(), ControllerError>;
}

pub(super) struct LiveController {
    pool: PgPool,
    sessions: Arc<SessionRegistry>,
}

impl LiveController {
    pub(super) fn new(pool: &PgPool, sessions: Arc<SessionRegistry>) -> Self {
        Self {
            pool: pool.clone(),
            sessions,
        }
    }
}

impl RunStartController for LiveController {
    async fn thread_resource(
        &self,
        thread_id: &str,
        scope: &StoredScope,
    ) -> Result<Option<Option<String>>, ControllerError> {
        Ok(
            sqlx::query_scalar("SELECT t.\"resourceId\" FROM scarlett_threads t WHERE id = $1 AND (
                (t.org_id = $2 AND t.project_id = $3) OR (t.org_id IS NULL AND t.project_id IS NULL
                AND EXISTS (SELECT 1 FROM source_control_sessions s WHERE s.session_id = t.id
                    AND s.org_id = $2 AND s.factory_project_id::text = $3::uuid::text)))")
                .bind(thread_id)
                .bind(scope.org_id())
                .bind(scope.project_id())
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    async fn opened_resource(&self, session: &str, scope: &StoredScope, owner: &str) -> Result<Option<String>, ControllerError> {
        if let Some(live) = self.sessions.get_session(session)
            && live.owner_id() == owner
            && live.state().value("factoryOrgId").as_ref().and_then(Value::as_str) == Some(scope.org_id())
        {
            return Ok(Some(live.resource_id().to_owned()));
        }
        Ok(sqlx::query_scalar(
            "SELECT user_id FROM source_control_sessions WHERE session_id = $1 AND org_id = $2 AND factory_project_id::text = $3 AND user_id = $4 AND visibility = 'private'",
        )
        .bind(session)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .bind(owner)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn create_session(
        &self,
        request: &CreateSession<'_>,
    ) -> Result<Vec<String>, ControllerError> {
        let session = factory_run_start_session::seed(&self.sessions, request)?;
        Ok(factory_run_start_session::plugin_instructions(&session))
    }

    async fn set_state(
        &self,
        session: &str,
        state: Map<String, Value>,
    ) -> Result<(), ControllerError> {
        let live = self
            .sessions
            .get_session(session)
            .ok_or_else(|| ControllerError::NotLive(session.to_owned()))?;
        live.state().merge(state);
        Ok(())
    }

    async fn set_tool_policy(
        &self,
        session: &str,
        tool: &str,
        policy: &str,
    ) -> Result<(), ControllerError> {
        let live = self
            .sessions
            .get_session(session)
            .ok_or_else(|| ControllerError::NotLive(session.to_owned()))?;
        live.state().set_policy(tool, policy);
        Ok(())
    }


}

pub(super) struct StartRequest<'a> {
    pub(super) scope: &'a StoredScope,
    pub(super) session: &'a str,
    pub(super) thread_title: &'a str,
    pub(super) kickoff_key: &'a str,
    pub(super) deferred: Option<DecisionRegistration<'a>>,
    pub(super) card: Option<&'a str>,
    pub(super) expected_binding: Option<&'a str>,
    pub(super) role: &'a str,
    pub(super) skill: Option<&'a str>,
    pub(super) input: &'a Map<String, Value>,
    pub(super) message: Option<&'a str>,
}

pub(super) struct SourceSession {
    pub(super) owner: String,
    pub(super) link: String,
    pub(super) branch: Option<String>,
    pub(super) base_branch: Option<String>,
}

pub(super) struct Accepted {
    pub(super) card: RunCard,
    pub(super) untrusted_checkout: bool,
    pub(super) externally_authored: bool,
}

pub(super) enum Started {
    Prepared(Value),
    NotFound,
    Refused(String),
    Superseded,
    OlderConflict,
}

pub(super) const SUPERSEDED_MESSAGE: &str = "Factory run binding was superseded before preparation.";
pub(super) const OLDER_CONFLICT_MESSAGE: &str = "This run-start key predates durable receipts and cannot be replayed safely.";

enum Rejection {
    NotFound,
    Refused(String),
    Superseded,
    OlderConflict,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum StartError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Controller(#[from] ControllerError),
    #[error("Factory decision registration lease was lost")]
    DecisionLeaseLost,
    #[error("Factory kickoff registration commit failed: {0}")]
    Commit(#[source] sqlx::Error),
}

pub(super) async fn start(
    storage: &ProjectReads,
    feed: &Feed,
    controller: &impl RunStartController,
    request: &StartRequest<'_>,
    source: &SourceSession,
    accepted: &Accepted,
) -> Result<Started, StartError> {
    if queue_reserved(request.session) {
        return Ok(Started::Refused(format!(
            "Thread {} is reserved for queued turns.",
            request.session
        )));
    }
    let pool = &storage.pool;
    let scope = session_scope(pool, request.scope).await?;
    let untrusted = accepted.untrusted_checkout || accepted.externally_authored;
    let existing = controller.thread_resource(request.session, request.scope).await?;
    let existing = match existing {
        None => controller.opened_resource(request.session, request.scope, &source.owner).await?.map(Some),
        found => found,
    };
    let resource = match existing {
        Some(Some(resource)) if resource == request.session => resource,
        existing if !untrusted => existing
            .flatten()
            .unwrap_or_else(|| request.scope.project_key().to_owned()),
        Some(_) => {
            return Ok(Started::Refused(format!(
                "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
                request.session
            )));
        }
        None => request.session.to_owned(),
    };
    let fingerprint =
        (request.deferred.is_none()).then(|| request_fingerprint(request, source, &resource));

    {
        let mut tx = pool.begin().await?;
        if !kickoff_scope_is_available(&mut tx, request.scope, request.kickoff_key).await? {
            tx.rollback().await?;
            return Ok(Started::Superseded);
        }
        let replay =
            pending_start_replay(&mut tx, request, source, &resource, fingerprint.as_deref())
                .await?;
        tx.rollback().await?;
        match replay {
            Ok(Some(prepared))
                if request.deferred.is_none() && request.expected_binding.is_none() =>
            {
                return Ok(Started::Prepared(prepared.response));
            }
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(Rejection::Refused(message)) => return Ok(Started::Refused(message)),
            Err(Rejection::NotFound) => return Ok(Started::NotFound),
            Err(Rejection::Superseded) => return Ok(Started::Superseded),
            Err(Rejection::OlderConflict) => return Ok(Started::OlderConflict),
        }
    }

    let existing_instructions = controller
        .create_session(&CreateSession {
            owner: &source.owner,
            org: request.scope.org_id(),
            session: request.session,
            resource: &resource,
            project: request.scope.project_key(),
        })
        .await?;
    let mut instructions = existing_instructions
        .into_iter()
        .filter(|instruction| {
            !instruction.starts_with(TARGET_INSTRUCTION)
                && !instruction.starts_with(UNNAMED_INSTRUCTION)
        })
        .map(Value::String)
        .collect::<Vec<_>>();
    instructions.push(Value::String(accepted.card.repository.instruction()));
    let mut state = Map::from_iter([
        ("factoryProjectId".to_owned(), json!(request.scope.project_key())),
        ("projectRepositoryId".to_owned(), json!(source.link)),
        ("factoryOrgId".to_owned(), json!(request.scope.org_id())),
        ("factoryModelScope".to_owned(), json!(scope)),
        ("factoryOwnerUserId".to_owned(), json!(source.owner)),
        ("pluginInstructions".to_owned(), Value::Array(instructions)),
    ]);
    if accepted.untrusted_checkout {
        state.insert("untrustedCheckout".to_owned(), Value::Bool(true));
        let metadata_base = accepted.card.stored.as_ref()
            .and_then(|card| card.metadata.as_ref())
            .or_else(|| request.input.get("metadata"))
            .and_then(|metadata| metadata.get("baseBranch"))
            .and_then(Value::as_str);
        if let Some(base) = source
            .base_branch
            .as_deref()
            .or(metadata_base)
            .filter(|base| !base.is_empty())
        {
            state.insert("baseRef".to_owned(), Value::String(base.to_owned()));
        }
    }
    controller.set_state(request.session, state).await?;
    controller
        .set_tool_policy(request.session, "factory_report_outcome", "allow")
        .await?;

    let pin_worker = request.role == "work" && !untrusted;
    let prepared = match prepare_with_retry(
        pool,
        request,
        source,
        &resource,
        pin_worker,
        fingerprint.as_deref(),
    )
    .await?
    {
        Ok(prepared) => prepared,
        Err(Rejection::Refused(message)) => return Ok(Started::Refused(message)),
        Err(Rejection::NotFound) => return Ok(Started::NotFound),
        Err(Rejection::Superseded) => return Ok(Started::Superseded),
        Err(Rejection::OlderConflict) => return Ok(Started::OlderConflict),
    };
    if !prepared.replayed {
        feed.touch(request.scope.project_key());
    }
    Ok(Started::Prepared(prepared.response))
}

async fn session_scope(pool: &PgPool, scope: &StoredScope) -> Result<&'static str, sqlx::Error> {
    let scope: Option<String> = sqlx::query_scalar(
        "SELECT model_scope FROM projects WHERE id = $1::uuid AND org_id = $2",
    )
    .bind(scope.project_id())
    .bind(scope.org_id())
    .fetch_one(pool)
    .await?;
    Ok(match scope.as_deref() {
        Some("factory" | "hybrid") => "factory",
        _ => "user",
    })
}

struct Prepared {
    response: Value,
    replayed: bool,
}

fn prepared_response(
    item: &str,
    binding: &str,
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
    revision: i64,
    replayed: bool,
) -> Value {
    let kickoff_status = if request.message.is_some() {
        "pending"
    } else {
        "sent"
    };
    json!({"prepared": {
        "workItemId": item,
        "bindingId": binding,
        "threadId": request.session,
        "resourceId": resource,
        "sessionId": request.session,
        "branch": source.branch,
        "revision": revision,
        "kickoffStatus": kickoff_status,
        "replayed": replayed,
    }})
}

fn canonical_json(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut fields = fields
                .into_iter()
                .map(|(key, value)| (key, canonical_json(value)))
                .collect::<Vec<_>>();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            Value::Object(fields.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical_json).collect()),
        value => value,
    }
}

fn request_fingerprint(
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
) -> String {
    let payload = canonical_json(json!({
        "project": request.scope.project_key(),
        "sessionId": request.session,
        "threadTitle": request.thread_title,
        "kickoffKey": request.kickoff_key,
        "workItem": {
            "id": request.card,
            "role": request.role,
            "input": request.input,
        },
        "message": request.message,
        "expectedBinding": request.expected_binding,
        "source": {
            "owner": source.owner,
            "link": source.link,
            "branch": source.branch,
            "baseBranch": source.base_branch,
        },
        "resource": resource,
    }));
    format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
}

async fn prepare_with_retry(
    pool: &PgPool,
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
    pin_worker: bool,
    fingerprint: Option<&str>,
) -> Result<Result<Prepared, Rejection>, StartError> {
    let mut attempt = 0;
    loop {
        let mut tx = match request.deferred {
            Some(registration) => registration.begin(pool).await?,
            None => pool.begin().await?,
        };
        if let Some(expected) = request.expected_binding
            && !expected_binding_live(&mut tx, request, expected).await?
        {
            tx.rollback().await?;
            return Ok(Err(Rejection::Superseded));
        }
        match prepare(&mut tx, request, source, resource, pin_worker, fingerprint).await {
            Ok(Ok(prepared)) => {
                if request.deferred.is_some() {
                    commit_registration(tx).await.map_err(StartError::Commit)?;
                } else {
                    tx.commit().await?;
                }
                return Ok(Ok(prepared));
            }
            Ok(Err(rejection)) => {
                tx.rollback().await?;
                return Ok(Err(rejection));
            }
            Err(failure) => {
                tx.rollback().await?;
                attempt += 1;
                if attempt == 3
                    || !failure
                        .as_database_error()
                        .is_some_and(|db| db.is_unique_violation())
                {
                    return Err(failure.into());
                }
            }
        }
    }
}

#[derive(sqlx::FromRow)]
struct StoredCard {
    id: String,
    work_item_id: String,
    joined: bool,
    board: Option<String>,
    stages: Option<Value>,
    stage_history: Option<Value>,
    sessions: Option<Value>,
    revision: i64,
    primary_type: Option<String>,
    worker_model: Option<String>,
}

const STORED_CARD: &str = "\
    SELECT b.id::text AS id, b.work_item_id, w.id IS NOT NULL AS joined, b.board, \
           b.stages::jsonb AS stages, b.stage_history::jsonb AS stage_history, \
           b.metadata::jsonb ->> 'workerModelId' AS worker_model, \
           b.sessions::jsonb AS sessions, b.revision::bigint AS revision, \
           (SELECT s.source_type FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id \
              AND s.org_id = b.org_id AND s.factory_project_id = b.factory_project_id \
            ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id LIMIT 1) AS primary_type \
    FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.id::text = $1 AND b.org_id = $2 AND b.factory_project_id = $3";

async fn stored_card(
    connection: &mut PgConnection,
    id: &str,
    scope: &StoredScope,
    lock: bool,
) -> Result<Option<StoredCard>, sqlx::Error> {
    let sql = if lock {
        format!("{STORED_CARD} FOR UPDATE OF b")
    } else {
        STORED_CARD.to_owned()
    };
    sqlx::query_as(&sql)
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(connection)
        .await
}

fn orphan(card: &StoredCard) -> String {
    format!(
        "Board item {} has no work item {}.",
        card.id, card.work_item_id
    )
}

async fn expected_binding_live(
    tx: &mut PgConnection,
    request: &StartRequest<'_>,
    expected: &str,
) -> Result<bool, sqlx::Error> {
    let Some(card) = request.card else {
        return Ok(false);
    };
    let live: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM factory_run_bindings \
         WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3 \
           AND work_item_id = $4 AND role = $5 AND status = 'active'",
    )
    .bind(expected)
    .bind(request.scope.org_id())
    .bind(request.scope.project_key())
    .bind(card)
    .bind(request.role)
    .fetch_optional(tx)
    .await?;
    Ok(live.is_some())
}

const SOURCE_CARD_SQL: &str = "SELECT b.id::text FROM factory_work_item_sources s \
    JOIN factory_board_items b ON b.work_item_id = s.work_item_id \
        AND b.org_id = s.org_id AND b.factory_project_id = s.factory_project_id \
    WHERE s.org_id = $1 AND s.factory_project_id = $2 AND s.source_key = $3 \
    ORDER BY s.created_at, s.id LIMIT 1";

async fn source_card_id(
    tx: &mut PgConnection,
    scope: &StoredScope,
    source: Option<&Value>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(key) = external_source_key(source) else {
        return Ok(None);
    };
    sqlx::query_scalar(SOURCE_CARD_SQL)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .bind(key)
        .fetch_optional(tx)
        .await
}

fn external_source_key(source: Option<&Value>) -> Option<String> {
    let source = source?.as_object()?;
    let field = |key: &str| source.get(key);
    let workspace = field("workspaceId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map_or_else(String::new, |id| format!("{id}:"));
    Some(format!(
        "{}:{}:{workspace}{}",
        js_string(field("integrationId")),
        js_string(field("type")),
        js_string(field("externalId")),
    ))
}

fn js_string(value: Option<&Value>) -> String {
    scarlett_runtime::github::js::js_to_string(value)
}

async fn kickoff_scope_is_available(
    tx: &mut PgConnection,
    scope: &StoredScope,
    kickoff_key: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('factory_run_start:' || $1::text, 0))",
    )
    .bind(kickoff_key)
    .execute(&mut *tx)
    .await?;
    let conflicting_scope: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM factory_pending_starts
             WHERE kickoff_key = $1 AND (org_id <> $2 OR factory_project_id <> $3)
         )",
    )
    .bind(kickoff_key)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .fetch_one(&mut *tx)
    .await?;
    Ok(!conflicting_scope)
}
async fn pending_start_replay(
    tx: &mut PgConnection,
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
    fingerprint: Option<&str>,
) -> Result<Result<Option<Prepared>, Rejection>, sqlx::Error> {
    type PriorStart = (String, Option<String>, Option<String>, Option<Value>);
    let prior: Option<PriorStart> = sqlx::query_as(
        r#"SELECT binding_id, message, request_fingerprint, prepared_response FROM factory_pending_starts
            WHERE org_id = $1 AND factory_project_id = $2 AND kickoff_key = $3
            LIMIT 1 FOR UPDATE"#,
    )
    .bind(request.scope.org_id())
    .bind(request.scope.project_key())
    .bind(request.kickoff_key)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((binding_id, prior_message, prior_fingerprint, prior_response)) = prior else {
        return Ok(Ok(None));
    };
    if fingerprint.is_some() && (prior_fingerprint.is_none() || prior_response.is_none()) {
        return Ok(Err(Rejection::OlderConflict));
    }
    if prior_message.as_deref() != request.message
        || request
            .expected_binding
            .is_some_and(|expected| expected != binding_id)
    {
        return Ok(Err(Rejection::Superseded));
    }
    if let Some(fingerprint) = fingerprint {
        if prior_fingerprint
            .as_deref()
            .is_some_and(|prior| prior != fingerprint)
        {
            return Ok(Err(Rejection::Superseded));
        }
        if prior_fingerprint.is_some() {
            let Some(mut response) = prior_response else {
                return Ok(Err(Rejection::Superseded));
            };
            let Some(prepared) = response.get_mut("prepared").and_then(Value::as_object_mut) else {
                return Ok(Err(Rejection::Superseded));
            };
            prepared.insert("replayed".to_owned(), Value::Bool(true));
            return Ok(Ok(Some(Prepared {
                response,
                replayed: true,
            })));
        }
    }
    let binding: Option<(String, String, String, String, String, String)> = sqlx::query_as(
        r#"SELECT work_item_id, role, thread_id, resource_id, session_id, branch
            FROM factory_run_bindings
            WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3
              AND status = 'active' FOR SHARE"#,
    )
    .bind(&binding_id)
    .bind(request.scope.org_id())
    .bind(request.scope.project_key())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((work_item, role, thread, bound_resource, session, branch)) = binding else {
        return Ok(Err(Rejection::Superseded));
    };
    let requested_item_matches = if let Some(card) = request.card {
        work_item == card
    } else if external_source_key(request.input.get("externalSource")).is_some() {
        source_card_id(tx, request.scope, request.input.get("externalSource"))
            .await?
            .as_deref()
            == Some(work_item.as_str())
    } else {
        true
    };
    if !requested_item_matches
        || role != request.role
        || thread != request.session
        || bound_resource != resource
        || session != request.session
        || branch != source.branch.as_deref().unwrap_or_default()
    {
        return Ok(Err(Rejection::Superseded));
    }
    let Some(card) = stored_card(tx, &work_item, request.scope, false).await? else {
        return Ok(Err(Rejection::Superseded));
    };
    if !card.joined {
        return Ok(Err(Rejection::Refused(orphan(&card))));
    }
    Ok(Ok(Some(Prepared {
        response: prepared_response(
            &card.id,
            &binding_id,
            request,
            source,
            resource,
            card.revision,
            true,
        ),
        replayed: true,
    })))
}

async fn prepare(
    tx: &mut PgConnection,
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
    pin_worker: bool,
    fingerprint: Option<&str>,
) -> Result<Result<Prepared, Rejection>, sqlx::Error> {
    let project = request.scope.project_key();
    if !kickoff_scope_is_available(tx, request.scope, request.kickoff_key).await? {
        return Ok(Err(Rejection::Superseded));
    }
    match pending_start_replay(tx, request, source, resource, fingerprint).await? {
        Ok(Some(prepared)) => return Ok(Ok(prepared)),
        Ok(None) => {}
        Err(rejection) => return Ok(Err(rejection)),
    }

    let now = Utc::now().trunc_subsecs(3);
    let session = json!({
        "sessionId": request.session,
        "branch": source.branch,
        "threadId": request.session,
        "startedBy": request.scope.user_id(),
    });
    let existing = match request.card {
        Some(card) => stored_card(tx, card, request.scope, true).await?,
        None => match source_card_id(tx, request.scope, request.input.get("externalSource")).await? {
            Some(card) => stored_card(tx, &card, request.scope, true).await?,
            None => None,
        },
    };
    let (item, revision, worker_model) = match existing {
        None if request.card.is_some() => return Ok(Err(Rejection::NotFound)),
        Some(card) if !card.joined => {
            return Ok(Err(Rejection::Refused(orphan(&card))));
        }
        Some(card) => {
            let revision = update_sessions(tx, request.scope, &card, request.role, session, now).await?;
            if request.deferred.is_some() {
                super::manual_run_consent::attach_prepared_revision(
                    tx,
                    request.scope.org_id(),
                    project,
                    request.kickoff_key,
                    &card.id,
                    card.revision,
                    revision,
                )
                .await?;
            }
            (card.id, revision, card.worker_model)
        }
        None => match insert_card(tx, request, session, now).await? {
            Ok(id) => {
                let model = request
                    .input
                    .get("metadata")
                    .and_then(|metadata| metadata.get("workerModelId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                (id, 1, model)
            }
            Err(message) => return Ok(Err(Rejection::Refused(message))),
        },
    };
    if scarlett_runtime::pg::planning_deferrals::blocks_claim(tx, request.scope.org_id(), project, &item).await? {
        return Ok(Err(Rejection::Refused("The work item is deferred in planning.".into())));
    }
    if request.role == "work" && !admitted_work(tx, request, &item).await? {
        return Ok(Err(Rejection::Refused(work_plan_admission::REFUSED.into())));
    }
    let locked = match scarlett_runtime::pg::clause_contracts::lock_for_dispatch(
        tx, request.scope.org_id(), project, &item, request.skill,
    ).await? {
        Ok(locked) => locked,
        Err(reason) => return Ok(Err(Rejection::Refused(reason.into()))),
    };
    let pinned = worker_model.as_deref().filter(|id| {
        pin_worker
            && matches!(
                id.split_once('/'),
                Some((
                    "local-5090" | "local-3090",
                    "qwen4-35b-a3b" | "qwen3.8-27b-uncensored"
                ))
            )
    });

    sqlx::query(
        "UPDATE factory_run_bindings SET status = 'revoked', revoked_at = $4 \
         WHERE org_id = $1 AND factory_project_id = $2 AND status = 'active' AND ( \
             (thread_id = $3 AND resource_id = $5 AND session_id = $3) \
          OR (work_item_id = $6 AND role = $7) \
          OR (work_item_id = $6 AND session_id = $3))",
    )
    .bind(request.scope.org_id())
    .bind(project)
    .bind(request.session)
    .bind(now)
    .bind(resource)
    .bind(&item)
    .bind(request.role)
    .execute(&mut *tx)
    .await?;
    let binding: String = sqlx::query_scalar(
        "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role, \
             thread_id, resource_id, session_id, branch, status, created_at, revoked_at, locked_contract) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $5, $7, 'active', $8, NULL, $9) \
         RETURNING id::text",
    )
    .bind(request.scope.org_id())
    .bind(project)
    .bind(&item)
    .bind(request.role)
    .bind(request.session)
    .bind(resource)
    .bind(source.branch.as_deref().unwrap_or_default())
    .bind(now)
    .bind(locked.as_ref().map(Json))
    .fetch_one(&mut *tx)
    .await?;
    let response = prepared_response(&item, &binding, request, source, resource, revision, false);
    sqlx::query(
        "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, \
             kickoff_key, message, status, attempts, available_at, lease_owner, lease_expires_at, \
             created_at, updated_at, request_fingerprint, prepared_response,
             work_item_generation, observed_parent, attempt_ordinal) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5::text, \
             CASE WHEN $5 IS NULL THEN 'sent' ELSE 'pending' END, 0, $6, NULL, NULL, $6, $6, $7, $8,
             CASE WHEN $5 IS NULL THEN NULL ELSE 1 END,
             NULL, NULL)",
    )
    .bind(request.scope.org_id())
    .bind(project)
    .bind(&binding)
    .bind(request.kickoff_key)
    .bind(request.message)
    .bind(now)
    .bind(fingerprint)
    .bind(Json(&response))
    .execute(&mut *tx)
    .await?;
    super::agent_controller::lifecycle::ensure_thread_on(
        tx, request.session, resource, &source.link, &source.owner,
        Some(&ProjectScope::new(request.scope.org_id(), request.scope.project_id())),
    ).await?;
    factory_run_start_session::bind_work_item(tx, &CreateSession {
        owner: &source.owner, org: request.scope.org_id(), session: request.session,
        resource, project,
    }, &item, pinned, request.thread_title).await?;
    bump_board_version(&mut *tx, request.scope.org_id(), project).await?;
    Ok(Ok(Prepared {
        response,
        replayed: false,
    }))
}

async fn admitted_work(tx: &mut PgConnection, request: &StartRequest<'_>, item: &str) -> Result<bool, sqlx::Error> {
    match request.deferred {
        Some(registration) if request.expected_binding.is_some() => registration.admit_recovery(tx).await,
        Some(registration) => registration.admit_work(tx, item).await,
        None if request.expected_binding.is_some() => Ok(true),
        None => Ok(work_plan_admission::admit(tx, request.scope.org_id(), request.scope.project_key(), item).await?.is_some()),
    }
}

async fn update_sessions(
    tx: &mut PgConnection,
    scope: &StoredScope,
    card: &StoredCard,
    role: &str,
    session: Value,
    now: chrono::DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    let mut sessions = match card.sessions.clone() {
        Some(Value::Object(sessions)) => sessions,
        _ => Map::new(),
    };
    sessions.insert(role.to_owned(), session);
    let review_in_use = if card.board.as_deref() == Some("review") {
        older_review_in_use(tx, scope.org_id(), scope.project_key()).await?
    } else {
        false
    };
    let mut placement = json!({
        "board": card.board,
        "stages": card.stages,
        "stage_history": card.stage_history,
    });
    let normalized =
        normalize_split_older_review(&mut placement, review_in_use, card.primary_type.as_deref())
            || placement["board"] != json!(card.board);
    sqlx::query_scalar(
        "UPDATE factory_board_items SET sessions = $3, revision = revision + 1, updated_at = $4, \
             board = CASE WHEN $5 THEN $6 ELSE board END, \
             stages = CASE WHEN $5 THEN $7 ELSE stages END, \
             stage_history = CASE WHEN $5 THEN $8 ELSE stage_history END, \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
                 date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $9 RETURNING revision::bigint",
    )
    .bind(&card.id)
    .bind(scope.org_id())
    .bind(Json(Value::Object(sessions)))
    .bind(now)
    .bind(normalized)
    .bind(placement["board"].as_str())
    .bind(Json(placement["stages"].clone()))
    .bind(Json(placement["stage_history"].clone()))
    .bind(scope.project_key())
    .fetch_one(&mut *tx)
    .await
}

async fn insert_card(
    tx: &mut PgConnection,
    request: &StartRequest<'_>,
    session: Value,
    now: chrono::DateTime<Utc>,
) -> Result<Result<String, String>, sqlx::Error> {
    let input = request.input;
    let id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *tx)
        .await?;
    let parent = input.get("parentWorkItemId").and_then(Value::as_str);
    if let Some(parent) = parent {
        match work_item_parent::validate(tx, request.scope.org_id(), request.scope.project_key(), &id, parent).await? {
            Relation::Valid => {}
            Relation::Invalid(message) => return Ok(Err(message.to_owned())),
        }
    }
    let stamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let stages = input.get("stages").cloned().unwrap_or_else(|| json!([]));
    let history = stages
        .as_array()
        .into_iter()
        .flatten()
        .map(|stage| json!({"stage": stage, "enteredAt": stamp, "by": request.scope.user_id()}))
        .collect::<Vec<_>>();
    let field = |key: &str| input.get(key).cloned().unwrap_or(Value::Null);
    let mut metadata = input.get("metadata").and_then(Value::as_object).cloned().unwrap_or_default();
    work_plan_admission::classify_filing(&mut metadata, work_plan_admission::FlowItem::Triage);
    if let Some(parent) = parent {
        metadata.insert("planType".into(), json!("unplanned"));
        metadata.insert("discoveredFrom".into(), json!(parent));
    }
    let row = json!({
        "id": id,
        "org_id": request.scope.org_id(),
        "factory_project_id": request.scope.project_key(),
        "board": field("board"),
        "external_source": field("externalSource"),
        "parent_work_item_id": parent,
        "title": field("title"),
        "description": field("description"),
        "stages": stages,
        "stage_history": history,
        "sessions": {request.role: session},
        "metadata": metadata,
        "triage_type": null,
        "accepted_at": null,
        "autonomy_armed_at": null,
        "plans_preapproved_at": null,
        "revision": 1,
        "created_by": request.scope.user_id(),
        "created_at": stamp,
        "updated_at": stamp,
    });
    let work_id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *tx)
        .await?;
    if !insert_split_card(tx, &row, &work_id).await? {
        return Ok(Err(
            "Factory work item could not be split for storage.".into()
        ));
    }
    Ok(Ok(id))
}

#[path = "manual-run-start-tests.rs"]
#[cfg(test)]
mod tests;
