//! Accepted manual run starts past preflight: the start coordinator's storage writes
//! (rules/start-coordinator.js:118-282, storage/domains/work-items/base.js:2715-2885), with the
//! live agent controller behind [`RunStartController`].

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{SecondsFormat, SubsecRound as _, Utc};
use dev::session_runtime::{SessionError, SessionRegistry};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool, types::Json};

use super::ProjectReads;
use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_metrics_storage::SplitWindow;
use super::factory_run_start_session::{self, CreateSession};
use super::factory_session_repository::RunCard;
use super::factory_tenant_credentials::prime_tenant_credentials_for_tenant;
use super::factory_work_item_parent::{self, Relation};
use super::factory_work_item_patch_store::{legacy_review_in_use, normalize_split_legacy_review};
use super::factory_work_item_split_migration::{
    copy_legacy_card_on, insert_split_card, unique_violation,
};

const LOCAL: &str = "local";
const JOURNAL_FILE: &str = "run-start-controller.journal";
/// Scarlett's `contextModels` (src/mastra/index.ts:149).
const REVIEW_MODEL: &str = "openai/gpt-6-luna";
/// Scarlett's `workItemModelIds` (src/mastra/work-models.ts:4).
const WORK_MODELS: &[&str] = &[
    "local-5090/qwen3.8-27b-uncensored",
    "local-3090/qwen3.8-27b-uncensored",
];
const TARGET_INSTRUCTION: &str = "Target repository: ";
const UNNAMED_INSTRUCTION: &str = "This card names no repository.";

#[derive(Debug, thiserror::Error)]
pub(super) enum ControllerError {
    #[error(transparent)]
    Journal(#[from] std::io::Error),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("session {0} is not live")]
    NotLive(String),
}

/// The in-process agent controller calls the coordinator makes around its storage writes
/// (start-coordinator.js:28-34, 83-94, 163-238, 269). Every call before `prepareRunStart`
/// can refuse the start without a storage write.
pub(super) trait RunStartController {
    /// `controller.queryThreadById`: `None` without a thread, else its resource.
    async fn thread_resource(
        &self,
        thread_id: &str,
    ) -> Result<Option<Option<String>>, ControllerError>;
    /// `controller.createSession(..)`, then the session's `state.get()?.pluginInstructions`.
    async fn create_session(
        &self,
        request: &CreateSession<'_>,
    ) -> Result<Vec<String>, ControllerError>;
    /// `session.state.set(updates)` on the live session `session`.
    async fn set_state(
        &self,
        session: &str,
        state: Map<String, Value>,
    ) -> Result<(), ControllerError>;
    /// `thread.rename({title, pin})` on the session's thread.
    async fn rename_thread(
        &self,
        thread: &str,
        title: &str,
        pin: bool,
    ) -> Result<(), ControllerError>;
    /// `thread.setSetting({key, value})` on the session's thread.
    async fn set_thread_setting(
        &self,
        thread: &str,
        key: &str,
        value: &Value,
    ) -> Result<(), ControllerError>;
    /// `permissions.setForTool({toolName, policy})` on the live session `session`.
    async fn set_tool_policy(
        &self,
        session: &str,
        tool: &str,
        policy: &str,
    ) -> Result<(), ControllerError>;
    /// `hydrateFactorySession(session, ..)`: the model the session settled on.
    async fn hydrate(&self, request: Value) -> Result<Option<String>, ControllerError>;
    /// A call whose result the coordinator does not read.
    async fn call(&self, name: &'static str, args: Vec<Value>) -> Result<(), ControllerError>;
}

/// Records every boundary call as one JSON line, so a replay compares them with the calls the
/// shipped coordinator made. Memory threads are read from the controller's Postgres store.
pub(super) struct JournalController {
    /// `None` when no app data directory resolves; recording then fails the start.
    path: Option<PathBuf>,
    pool: PgPool,
    sessions: Arc<SessionRegistry>,
}

impl JournalController {
    pub(super) fn new(pool: &PgPool, sessions: Arc<SessionRegistry>) -> Self {
        Self {
            path: crate::catalog_environment::app_data_dir().map(|dir| dir.join(JOURNAL_FILE)),
            pool: pool.clone(),
            sessions,
        }
    }

    fn record(&self, call: &str, args: Vec<Value>) -> Result<(), ControllerError> {
        let path = self.path.as_ref().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no app data directory for the run-start controller journal",
            )
        })?;
        let mut line = serde_json::to_vec(&json!({"call": call, "args": args}))
            .map_err(std::io::Error::other)?;
        line.push(b'\n');
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(&line)?;
        Ok(())
    }
}

impl RunStartController for JournalController {
    async fn thread_resource(
        &self,
        thread_id: &str,
    ) -> Result<Option<Option<String>>, ControllerError> {
        self.record("queryThreadById", vec![json!({"threadId": thread_id})])?;
        Ok(
            sqlx::query_scalar("SELECT \"resourceId\" FROM mastra_threads WHERE id = $1")
                .bind(thread_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    async fn create_session(
        &self,
        request: &CreateSession<'_>,
    ) -> Result<Vec<String>, ControllerError> {
        self.record("createSession", vec![request.json()])?;
        let session = factory_run_start_session::seed(&self.sessions, request)?;
        self.record("state.get", Vec::new())?;
        Ok(factory_run_start_session::plugin_instructions(&session))
    }

    async fn hydrate(&self, request: Value) -> Result<Option<String>, ControllerError> {
        let model = request["defaultModelId"].as_str().map(str::to_owned);
        self.record("hydrateFactorySession", vec![request])?;
        Ok(model)
    }

    async fn call(&self, name: &'static str, args: Vec<Value>) -> Result<(), ControllerError> {
        self.record(name, args)
    }

    async fn set_state(
        &self,
        session: &str,
        state: Map<String, Value>,
    ) -> Result<(), ControllerError> {
        self.record("state.set", vec![Value::Object(state.clone())])?;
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
        self.record(
            "permissions.setForTool",
            vec![json!({"toolName": tool, "policy": policy})],
        )?;
        let live = self
            .sessions
            .get_session(session)
            .ok_or_else(|| ControllerError::NotLive(session.to_owned()))?;
        live.state().set_policy(tool, policy);
        Ok(())
    }

    async fn rename_thread(
        &self,
        thread: &str,
        title: &str,
        pin: bool,
    ) -> Result<(), ControllerError> {
        self.record("thread.rename", vec![json!({"title": title, "pin": pin})])?;
        factory_run_start_session::rename_thread(&self.pool, thread, title, pin).await?;
        Ok(())
    }

    async fn set_thread_setting(
        &self,
        thread: &str,
        key: &str,
        value: &Value,
    ) -> Result<(), ControllerError> {
        self.record(
            "thread.setSetting",
            vec![json!({"key": key, "value": value})],
        )?;
        factory_run_start_session::set_thread_setting(&self.pool, thread, key, value).await?;
        Ok(())
    }
}

pub(super) struct StartRequest<'a> {
    pub(super) project: &'a str,
    pub(super) session: &'a str,
    pub(super) thread_title: &'a str,
    pub(super) kickoff_key: &'a str,
    pub(super) card: Option<&'a str>,
    pub(super) expected_binding: Option<&'a str>,
    pub(super) role: &'a str,
    pub(super) input: &'a Map<String, Value>,
}

/// The source session preflight resolved (start-coordinator.js:51-70).
pub(super) struct SourceSession {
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
    /// A thrown coordinator error: the route answers 500 with its message.
    Refused(String),
    /// The expected run binding was superseded before preparation (base.js:2716-2727).
    Superseded,
}

/// The message of the superseded error the manual route answers with (base.js:97-101).
pub(super) const SUPERSEDED_MESSAGE: &str =
    "Factory run binding was superseded before preparation.";

/// A prepare that wrote nothing: a coordinator refusal, or a superseded expected binding.
enum Rejection {
    Refused(String),
    Superseded,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum StartError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Controller(#[from] ControllerError),
}

pub(super) async fn start(
    storage: &ProjectReads,
    window: &SplitWindow,
    feed: &Feed,
    controller: &impl RunStartController,
    request: &StartRequest<'_>,
    source: &SourceSession,
    accepted: &Accepted,
) -> Result<Started, StartError> {
    let pool = &storage.pool;
    let (scope, session_model) = session_model(pool, request.project).await?;
    let stored = accepted.card.stored.as_ref();
    let item_metadata = match stored {
        Some(card) => card.metadata.as_ref(),
        None => request.input.get("metadata"),
    };

    // runMemoryResource (start-coordinator.js:28-34).
    let untrusted = accepted.untrusted_checkout || accepted.externally_authored;
    let existing = controller.thread_resource(request.session).await?;
    let resource = match existing {
        Some(Some(resource)) if resource == request.session => resource,
        existing if !untrusted => existing
            .flatten()
            .unwrap_or_else(|| request.project.to_owned()),
        Some(_) => {
            return Ok(Started::Refused(format!(
                "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
                request.session
            )));
        }
        None => request.session.to_owned(),
    };

    let existing_instructions = controller
        .create_session(&CreateSession {
            owner: LOCAL,
            session: request.session,
            resource: &resource,
            project: request.project,
            source_link: &source.link,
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
        ("factoryProjectId".to_owned(), json!(request.project)),
        ("projectRepositoryId".to_owned(), json!(source.link)),
        ("factoryOrgId".to_owned(), json!(LOCAL)),
        ("factoryModelScope".to_owned(), json!(scope)),
        ("factoryOwnerUserId".to_owned(), json!(LOCAL)),
        ("pluginInstructions".to_owned(), Value::Array(instructions)),
    ]);
    if accepted.untrusted_checkout {
        state.insert("untrustedCheckout".to_owned(), Value::Bool(true));
        let metadata_base = item_metadata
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
    prime_tenant_credentials_for_tenant(pool, &storage.sandbox_env_key, LOCAL, LOCAL, scope).await;

    let context_model = (request.role == "review").then_some(REVIEW_MODEL);
    let pinned = item_metadata
        .and_then(|metadata| metadata.get("workerModelId"))
        .and_then(Value::as_str)
        .filter(|model| request.role == "work" && WORK_MODELS.contains(model));
    let mut hydrate = json!({"orgId": LOCAL, "modelScope": scope, "ownerUserId": LOCAL});
    if let Some(model) = context_model.or(pinned).or(session_model.as_deref()) {
        hydrate["defaultModelId"] = Value::String(model.to_owned());
    }
    let selected = controller.hydrate(hydrate).await?;
    if let (None, Some(pinned)) = (context_model, pinned)
        && selected.as_deref() != Some(pinned)
    {
        return Ok(Started::Refused(format!(
            "Could not start Factory work on its assigned model {pinned}"
        )));
    }
    controller
        .set_tool_policy(request.session, "factory_report_outcome", "allow")
        .await?;
    controller
        .rename_thread(request.session, request.thread_title, false)
        .await?;
    controller
        .set_thread_setting(request.session, "factorySessionId", &json!(request.session))
        .await?;

    controller.call("prepareRunStart", Vec::new()).await?;
    let prepared = match prepare_with_retry(pool, window, request, source, &resource).await? {
        Ok(prepared) => prepared,
        Err(Rejection::Refused(message)) => return Ok(Started::Refused(message)),
        Err(Rejection::Superseded) => return Ok(Started::Superseded),
    };
    if prepared.card_written {
        bump_board_version(pool, LOCAL, request.project).await?;
        feed.touch(request.project);
    }
    controller
        .set_thread_setting(request.session, "factoryWorkItemId", &json!(prepared.item))
        .await?;
    controller.call("markPendingStart", Vec::new()).await?;
    // markPendingStart (base.js:2879-2885).
    sqlx::query(
        "UPDATE factory_pending_starts SET status = 'sent', \
         updated_at = date_trunc('milliseconds', clock_timestamp()) WHERE binding_id = $1",
    )
    .bind(&prepared.binding)
    .execute(pool)
    .await?;
    Ok(Started::Prepared(json!({"prepared": {
        "workItemId": prepared.item,
        "bindingId": prepared.binding,
        "threadId": request.session,
        "resourceId": resource,
        "sessionId": request.session,
        "branch": source.branch,
        "revision": prepared.revision,
        "kickoffStatus": "sent",
        "replayed": prepared.replayed,
    }})))
}

/// resolveFactorySessionModel (session/factory-session.js:14-39) for a run
/// (effectiveModelScope, projects/base.js:18-21).
async fn session_model(
    pool: &PgPool,
    project: &str,
) -> Result<(&'static str, Option<String>), sqlx::Error> {
    let (scope, default_model): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT model_scope, default_model_id FROM factory_projects \
         WHERE id = $1::uuid AND org_id = $2",
    )
    .bind(project)
    .bind(LOCAL)
    .fetch_one(pool)
    .await?;
    if matches!(scope.as_deref(), Some("factory" | "hybrid")) {
        return Ok(("factory", default_model.filter(|model| !model.is_empty())));
    }
    let personal = sqlx::query_scalar::<_, String>(
        "SELECT model_id FROM user_default_models WHERE org_id = $1 AND user_id = $2",
    )
    .bind(LOCAL)
    .bind(LOCAL)
    .fetch_optional(pool)
    .await;
    Ok(match personal {
        Ok(model) => ("user", model.filter(|model| !model.is_empty())),
        Err(failure) => {
            eprintln!(
                "[Factory] Owner default model lookup failed; using the mode default model: {failure}"
            );
            ("user", None)
        }
    })
}

struct Prepared {
    item: String,
    binding: String,
    revision: i64,
    replayed: bool,
    card_written: bool,
}

/// prepareRunStart retries a transaction that lost a unique race (base.js:2870-2877).
async fn prepare_with_retry(
    pool: &PgPool,
    window: &SplitWindow,
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
) -> Result<Result<Prepared, Rejection>, sqlx::Error> {
    let mut attempt = 0;
    loop {
        let mut tx = pool.begin().await?;
        if let Some(expected) = request.expected_binding
            && !expected_binding_live(&mut tx, request, expected).await?
        {
            tx.rollback().await?;
            return Ok(Err(Rejection::Superseded));
        }
        match prepare(&mut tx, window, request, source, resource).await {
            Ok(Ok(prepared)) => {
                tx.commit().await?;
                return Ok(Ok(prepared));
            }
            Ok(Err(message)) => {
                tx.rollback().await?;
                return Ok(Err(Rejection::Refused(message)));
            }
            Err(failure) => {
                tx.rollback().await?;
                attempt += 1;
                if attempt == 3 || !unique_violation(&failure) {
                    return Err(failure);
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
}

// cards.js:56-91 joins a placement with its work item and origin-first sources.
const STORED_CARD: &str = "\
    SELECT b.id::text AS id, b.work_item_id, w.id IS NOT NULL AS joined, b.board, \
           b.stages::jsonb AS stages, b.stage_history::jsonb AS stage_history, \
           b.sessions::jsonb AS sessions, b.revision::bigint AS revision, \
           (SELECT s.source_type FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id \
            ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id LIMIT 1) AS primary_type \
    FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.id::text = $1 AND b.org_id = $2 AND b.factory_project_id = $3";

async fn stored_card(
    connection: &mut PgConnection,
    id: &str,
    project: &str,
    lock: bool,
) -> Result<Option<StoredCard>, sqlx::Error> {
    let sql = if lock {
        format!("{STORED_CARD} FOR UPDATE OF b")
    } else {
        STORED_CARD.to_owned()
    };
    sqlx::query_as(&sql)
        .bind(id)
        .bind(LOCAL)
        .bind(project)
        .fetch_optional(connection)
        .await
}

fn orphan(card: &StoredCard) -> String {
    format!(
        "Board item {} has no work item {}.",
        card.id, card.work_item_id
    )
}

// base.js:2716-2727: the expected binding must still be this card's active binding for the role.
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
    .bind(LOCAL)
    .bind(request.project)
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

// base.js:2765-2767: a create without a work item id finds its card by externalSourceKey.
async fn source_card_id(
    tx: &mut PgConnection,
    project: &str,
    source: Option<&Value>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(key) = external_source_key(source) else {
        return Ok(None);
    };
    sqlx::query_scalar(SOURCE_CARD_SQL)
        .bind(LOCAL)
        .bind(project)
        .bind(key)
        .fetch_optional(tx)
        .await
}

/// base.js:148-152 externalSourceKey, evaluated with JS semantics: a falsy source has no key,
/// and each segment is JS `String()` of its field, so a missing field reads as `undefined`.
fn external_source_key(source: Option<&Value>) -> Option<String> {
    if !js_truthy(source) {
        return None;
    }
    let field = |key: &str| source.and_then(|value| value.get(key));
    let workspace = if js_truthy(field("workspaceId")) {
        format!("{}:", js_string(field("workspaceId")))
    } else {
        String::new()
    };
    Some(format!(
        "{}:{}:{workspace}{}",
        js_string(field("integrationId")),
        js_string(field("type")),
        js_string(field("externalId")),
    ))
}

/// JS truthiness of an optional JSON value.
fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JS `String(value)`; an absent field is `undefined`.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map_or_else(|| number.to_string(), js_number),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}

/// JS Number::toString(10): shortest round-trip digits, positional up to 1e21, exponent form beyond.
fn js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", value.abs());
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let Ok(exponent) = exponent.parse::<i32>() else {
        return scientific;
    };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let len = digits.len() as i32;
    let point = exponent + 1;
    let body = if (len..=21).contains(&point) {
        format!("{digits}{}", "0".repeat((point - len) as usize))
    } else if (1..=21).contains(&point) {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    } else if (-5..=0).contains(&point) {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let tail = if len == 1 {
            String::new()
        } else {
            format!(".{}", &digits[1..])
        };
        let exp_sign = if exponent >= 0 { "+" } else { "-" };
        format!("{}{tail}e{exp_sign}{}", &digits[..1], exponent.abs())
    };
    format!("{sign}{body}")
}

async fn prepare(
    tx: &mut PgConnection,
    window: &SplitWindow,
    request: &StartRequest<'_>,
    source: &SourceSession,
    resource: &str,
) -> Result<Result<Prepared, String>, sqlx::Error> {
    let project = request.project;
    // A kickoff key already prepared replays its active binding (base.js:2729-2756).
    let prior: Option<(String, String)> = sqlx::query_as(
        "SELECT id::text, binding_id FROM factory_pending_starts \
         WHERE org_id = $1 AND factory_project_id = $2 AND kickoff_key = $3",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(request.kickoff_key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((prior_id, binding_id)) = prior {
        let binding: Option<(String, String)> = sqlx::query_as(
            "SELECT work_item_id, status FROM factory_run_bindings \
             WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3",
        )
        .bind(&binding_id)
        .bind(LOCAL)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((work_item, status)) = binding
            && let Some(card) = stored_card(tx, &work_item, project, false).await?
        {
            if !card.joined {
                return Ok(Err(orphan(&card)));
            }
            if status == "active" {
                return Ok(Ok(Prepared {
                    item: card.id,
                    binding: binding_id,
                    revision: card.revision,
                    replayed: true,
                    card_written: false,
                }));
            }
        }
        sqlx::query(
            "DELETE FROM factory_pending_starts \
             WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3",
        )
        .bind(&prior_id)
        .bind(LOCAL)
        .bind(project)
        .execute(&mut *tx)
        .await?;
    }

    let now = Utc::now().trunc_subsecs(3);
    let session = json!({
        "sessionId": request.session,
        "branch": source.branch,
        "threadId": request.session,
        "startedBy": LOCAL,
    });
    let existing = match request.card {
        Some(card) => stored_card(tx, card, project, true).await?,
        None => match source_card_id(tx, project, request.input.get("externalSource")).await? {
            Some(card) => stored_card(tx, &card, project, true).await?,
            None => None,
        },
    };
    let (item, revision) = match existing {
        Some(card) if !card.joined => return Ok(Err(orphan(&card))),
        Some(card) => {
            let revision = update_sessions(tx, &card, request.role, session, now).await?;
            (card.id, revision)
        }
        None => match insert_card(tx, window, request, session, now).await? {
            Ok(id) => (id, 1),
            Err(message) => return Ok(Err(message)),
        },
    };

    // Revoke the session's, the role's, and the card's other active bindings (base.js:2805-2835).
    sqlx::query(
        "UPDATE factory_run_bindings SET status = 'revoked', revoked_at = $4 \
         WHERE org_id = $1 AND factory_project_id = $2 AND status = 'active' AND ( \
             (thread_id = $3 AND resource_id = $5 AND session_id = $3) \
          OR (work_item_id = $6 AND role = $7) \
          OR (work_item_id = $6 AND session_id = $3))",
    )
    .bind(LOCAL)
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
             thread_id, resource_id, session_id, branch, status, created_at, revoked_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $5, $7, 'active', $8, NULL) \
         RETURNING id::text",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(&item)
    .bind(request.role)
    .bind(request.session)
    .bind(resource)
    .bind(source.branch.as_deref())
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, \
             kickoff_key, message, status, attempts, available_at, lease_owner, lease_expires_at, \
             created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, NULL, 'pending', 0, $5, NULL, NULL, $5, $5)",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(&binding)
    .bind(request.kickoff_key)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    Ok(Ok(Prepared {
        item,
        binding,
        revision,
        replayed: false,
        card_written: true,
    }))
}

/// applyUpdate with `{sessions: {[role]: session}}` (base.js:330-354) through
/// Cards.updateAtomic (cards.js:254-348): the merged JSON always differs from the stored row,
/// so the placement is written and a retired Review placement is stored as Work.
async fn update_sessions(
    tx: &mut PgConnection,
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
        let project: String = sqlx::query_scalar(
            "SELECT factory_project_id FROM factory_board_items WHERE id::text = $1",
        )
        .bind(&card.id)
        .fetch_one(&mut *tx)
        .await?;
        legacy_review_in_use(tx, LOCAL, &project).await?
    } else {
        false
    };
    let mut placement = json!({
        "board": card.board,
        "stages": card.stages,
        "stage_history": card.stage_history,
    });
    let normalized =
        normalize_split_legacy_review(&mut placement, review_in_use, card.primary_type.as_deref())
            || placement["board"] != json!(card.board);
    sqlx::query_scalar(
        "UPDATE factory_board_items SET sessions = $3, revision = revision + 1, updated_at = $4, \
             board = CASE WHEN $5 THEN $6 ELSE board END, \
             stages = CASE WHEN $5 THEN $7 ELSE stages END, \
             stage_history = CASE WHEN $5 THEN $8 ELSE stage_history END, \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
                 date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE id::text = $1 AND org_id = $2 RETURNING revision::bigint",
    )
    .bind(&card.id)
    .bind(LOCAL)
    .bind(Json(Value::Object(sessions)))
    .bind(now)
    .bind(normalized)
    .bind(placement["board"].as_str())
    .bind(Json(placement["stages"].clone()))
    .bind(Json(placement["stage_history"].clone()))
    .fetch_one(&mut *tx)
    .await
}

/// insertOne for a card the project does not hold (base.js:2779-2804, cards.js:233-253):
/// a fresh placement id, never the requested one.
async fn insert_card(
    tx: &mut PgConnection,
    window: &SplitWindow,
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
        // #copyLegacyParent then validateParentRelation (base.js:1020-1025, 2780-2784).
        copy_legacy_card_on(tx, window, LOCAL, parent).await?;
        match factory_work_item_parent::validate(tx, LOCAL, request.project, &id, parent).await? {
            Relation::Valid => {}
            Relation::Legacy => {
                return Ok(Err("Related work item not found in this project.".into()));
            }
            Relation::Invalid(message) => return Ok(Err(message.to_owned())),
        }
    }
    let stamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let stages = input.get("stages").cloned().unwrap_or_else(|| json!([]));
    let history = stages
        .as_array()
        .into_iter()
        .flatten()
        .map(|stage| json!({"stage": stage, "enteredAt": stamp, "by": LOCAL}))
        .collect::<Vec<_>>();
    let field = |key: &str| input.get(key).cloned().unwrap_or(Value::Null);
    let row = json!({
        "id": id,
        "org_id": LOCAL,
        "factory_project_id": request.project,
        "board": field("board"),
        "external_source": field("externalSource"),
        "parent_work_item_id": parent,
        "title": field("title"),
        "description": field("description"),
        "stages": stages,
        "stage_history": history,
        "sessions": {request.role: session},
        "metadata": field("metadata"),
        "triage_type": null,
        "accepted_at": null,
        "autonomy_armed_at": null,
        "plans_preapproved_at": null,
        "revision": 1,
        "created_by": LOCAL,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// externalSourceKey outputs recorded from the shipped original (base.js:148-152).
    const VECTORS: &str = include_str!("external-source-key-vectors.json");

    #[test]
    fn external_source_key_matches_the_shipped_original() {
        let recorded: Value = serde_json::from_str(VECTORS).expect("vectors are JSON");
        for vector in recorded["vectors"].as_array().expect("vector list") {
            let expected = vector["key"].as_str();
            let actual = external_source_key(vector.get("source"));
            assert_eq!(actual.as_deref(), expected, "vector {}", vector["name"]);
        }
    }
}
