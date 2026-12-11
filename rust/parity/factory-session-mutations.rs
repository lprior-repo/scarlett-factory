//! Database-only preflight and mutations for user-session lifecycle routes.

use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dev::session_runtime::start_session_sandbox;
use factory_live_sessions::live_runs::LiveRunRegistry;
use factory_live_sessions::session_manage_permission::{
    GatedSession, ManagePermission, OrgAdminCheck, Tenant, session_manage_permission,
};
use factory_live_sessions::session_sandbox_start::{HostError, StartSession};
use factory_turn::FactoryError;
use factory_turn::message_store::{Author, MessageStore, SignalThread, mark_owner_change};
use mastra_sessions::memory_resource::memory_resource_of;
use mastra_sessions::{SessionIdentity, Thread, Visibility};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_session_thread_move as thread_move;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const SESSION: &str = "SELECT s.id::text AS id, s.org_id, s.user_id, s.factory_project_id, s.branch, \
    s.origin_session_id, CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END AS visibility, \
    json_build_object( \
      'id', s.id, 'sessionId', s.session_id, 'projectRepositoryId', s.project_repository_id, \
      'factoryProjectId', s.factory_project_id, 'orgId', s.org_id, 'userId', s.user_id, \
      'branch', s.branch, 'title', s.title, \
      'visibility', CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END, \
      'originSessionId', s.origin_session_id, 'originThreadId', s.origin_thread_id, \
      'originMutedAt', to_char(s.origin_muted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
      'baseBranch', s.base_branch, 'sandboxId', s.sandbox_id, 'sandboxWorkdir', s.sandbox_workdir, \
      'materializedAt', to_char(s.materialized_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
      'firstMessageAt', to_char(s.first_message_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
      'firstMeaningfulExecAt', to_char(s.first_meaningful_exec_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
      'createdAt', to_char(s.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
      'updatedAt', to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') \
    ) AS value \
    FROM source_control_sessions s \
    JOIN factory_project_repositories l ON l.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) AND s.org_id = $3";

#[derive(sqlx::FromRow)]
struct Session {
    id: String,
    org_id: String,
    user_id: String,
    factory_project_id: Option<String>,
    branch: String,
    origin_session_id: Option<String>,
    visibility: String,
    value: Value,
}

async fn find_session(
    pool: &PgPool,
    integrations: &[&str],
    session_id: &str,
) -> Result<Option<Session>, sqlx::Error> {
    sqlx::query_as::<_, Session>(SESSION)
        .bind(session_id)
        .bind(integrations)
        .bind(LOCAL)
        .fetch_optional(pool)
        .await
}

async fn run_bound(
    pool: &PgPool,
    session: &Session,
    session_id: &str,
) -> Result<bool, sqlx::Error> {
    let Some(project_id) = session.factory_project_id.as_deref() else {
        return Ok(false);
    };
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_run_bindings \
         WHERE org_id = $1 AND factory_project_id = $2 AND session_id = $3)",
    )
    .bind(&session.org_id)
    .bind(project_id)
    .bind(session_id)
    .fetch_one(pool)
    .await
}
enum OwnerTransfer {
    Transferred,
    Conflict,
}

/// Records the owner-change signal in every thread `listFactorySessionThreads` returns, in the
/// transfer's transaction. The original writes it after the transfer commits and logs a failure
/// without undoing the transfer; the savepoint gives the same result here. SHARE mode conflicts
/// with the ROW EXCLUSIVE lock every thread write takes, so no thread can appear between the
/// listing and the commit.
async fn transfer_owner(
    pool: &PgPool,
    integrations: &[&str],
    session: &Session,
    session_id: &str,
    expected_owner_id: &str,
) -> Result<OwnerTransfer, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("LOCK TABLE mastra_threads IN SHARE MODE")
        .execute(&mut *transaction)
        .await?;
    let updated = sqlx::query_scalar::<_, bool>(
        "UPDATE source_control_sessions s SET user_id = $2, \
         updated_at = date_trunc('milliseconds', clock_timestamp()) \
         WHERE s.session_id = $1 AND s.org_id = $3 AND s.user_id = $4 \
           AND s.visibility <> 'private' \
           AND EXISTS (SELECT 1 FROM factory_project_repositories l \
             JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
             WHERE l.id = s.project_repository_id::uuid AND c.integration_id = ANY($5)) \
         RETURNING TRUE",
    )
    .bind(session_id)
    .bind(LOCAL)
    .bind(&session.org_id)
    .bind(expected_owner_id)
    .bind(integrations)
    .fetch_optional(&mut *transaction)
    .await?
    .is_some();
    if !updated {
        transaction.rollback().await?;
        return Ok(OwnerTransfer::Conflict);
    }
    sqlx::query("SAVEPOINT owner_signal")
        .execute(&mut *transaction)
        .await?;
    let signal = match session_signal_threads(&mut transaction, session, session_id).await {
        Ok(threads) => write_owner_signals(&mut transaction, &threads).await,
        Err(error) => Err(error),
    };
    match signal {
        Ok(()) => {
            sqlx::query("RELEASE SAVEPOINT owner_signal")
                .execute(&mut *transaction)
                .await?;
        }
        Err(error) => {
            tracing::error!(session_id, %error, "Failed to mark the ownership change in the transcript");
            sqlx::query("ROLLBACK TO SAVEPOINT owner_signal")
                .execute(&mut *transaction)
                .await?;
        }
    }
    transaction.commit().await?;
    Ok(OwnerTransfer::Transferred)
}

struct OwnerTransferAudit {
    org_id: String,
    actor_id: String,
    session_db_id: String,
    session_title: Option<String>,
    session_branch: String,
    expected_owner_id: String,
    new_owner_id: String,
    factory_project_id: Option<String>,
    project_repository_id: Option<String>,
}

async fn record_owner_transfer_audit(
    pool: &PgPool,
    audit: OwnerTransferAudit,
) -> Result<(), sqlx::Error> {
    let target_name = audit
        .session_title
        .as_deref()
        .unwrap_or(&audit.session_branch);
    let targets = json!([{"type": "session", "id": audit.session_db_id, "name": target_name}]);
    let metadata = json!({"toOwnerId": audit.new_owner_id, "fromOwnerId": audit.expected_owner_id});
    // The original passes no actor profile or request context for this event, so the store
    // writes them as absent/empty (storage/domains/audit/base.js:163-177).
    sqlx::query(
        "INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata, \
         factory_project_id, project_repository_id, context, occurred_at) \
         VALUES (gen_random_uuid(), $1, $2, 'human', 'factory.session.owner_transferred', $3, $4, \
         $5, $6, '{}'::jsonb, date_trunc('milliseconds', statement_timestamp()))",
    )
    .bind(&audit.org_id)
    .bind(&audit.actor_id)
    .bind(targets)
    .bind(metadata)
    .bind(audit.factory_project_id.as_deref())
    .bind(audit.project_repository_id.as_deref())
    .execute(pool)
    .await?;
    Ok(())
}

fn not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Session not found"}),
        headers,
    )
}

fn method_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response()
}

fn error_response(headers: &axum::http::HeaderMap, message: &str, status: StatusCode) -> Response {
    native_json(status, json!({"error": message}), headers)
}
const OWNER_SESSION_FIELDS: [&str; 20] = [
    "id",
    "sessionId",
    "projectRepositoryId",
    "factoryProjectId",
    "orgId",
    "userId",
    "branch",
    "title",
    "visibility",
    "originSessionId",
    "originThreadId",
    "originMutedAt",
    "baseBranch",
    "sandboxId",
    "sandboxWorkdir",
    "materializedAt",
    "firstMessageAt",
    "firstMeaningfulExecAt",
    "createdAt",
    "updatedAt",
];

fn owner_session_response(headers: &axum::http::HeaderMap, value: &Value) -> Response {
    let Some(object) = value.as_object() else {
        return error_response(
            headers,
            "Native session ownership response failed",
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    };
    let mut body = String::from("{\"session\":{");
    for (index, field) in OWNER_SESSION_FIELDS.iter().enumerate() {
        let Some(value) = object.get(*field) else {
            return error_response(
                headers,
                "Native session ownership response failed",
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        };
        let Ok(value) = serde_json::to_string(value) else {
            return error_response(
                headers,
                "Native session ownership response failed",
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        };
        if index > 0 {
            body.push(',');
        }
        body.push('"');
        body.push_str(field);
        body.push_str("\":");
        body.push_str(&value);
    }
    body.push_str("}}");
    super::native_raw_json(StatusCode::OK, body, headers)
}

fn internal_error(headers: &axum::http::HeaderMap, context: &str, error: &sqlx::Error) -> Response {
    eprintln!("{context}: {error}");
    error_response(
        headers,
        "Internal server error",
        StatusCode::INTERNAL_SERVER_ERROR,
    )
}

async fn read_json(
    request: Request,
) -> Result<(axum::http::request::Parts, Value), (axum::http::request::Parts, StatusCode)> {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, BODY_LIMIT)
        .await
        .map_err(|_| (parts.clone(), StatusCode::PAYLOAD_TOO_LARGE))?;
    let value =
        serde_json::from_slice(&bytes).map_err(|_| (parts.clone(), StatusCode::BAD_REQUEST))?;
    Ok((parts, value))
}

// Retirement of a local session: clear the board cards' references (revision bumped, as the
// original's clearSessionReferences does) and delete the session row, in one transaction.
// No sandbox is torn down here. Warm sandboxes (spawned processes, mounts) are created only by
// the sandbox start and conversation-open paths, which the original still serves (see
// `sandbox/start` in the route registry). Native-only mode has no original, so no warm sandbox
// can exist there and this retirement is complete. Once sandbox start is ported natively, this
// path must also destroy the session's tracked process group and directories, as the original's
// reclaimDeletedSessionSandbox does; until then, comparison mode can leave an original-held VM.
pub(super) async fn retire_session(
    pool: &PgPool,
    org_id: &str,
    id: &str,
    session_id: &str,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "UPDATE factory_board_items SET \
         sessions = (SELECT COALESCE(jsonb_object_agg(e.key, e.value), '{}'::jsonb) \
         FROM jsonb_each(sessions) AS e WHERE e.value->>'sessionId' <> $2), \
         revision = revision + 1, updated_at = now() \
         WHERE org_id = $1 AND EXISTS \
         (SELECT 1 FROM jsonb_each(sessions) AS e WHERE e.value->>'sessionId' = $2)",
    )
    .bind(org_id)
    .bind(session_id)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM source_control_session_repositories WHERE session_id = $1")
        .bind(session_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM source_control_sessions WHERE id = $1::uuid AND org_id = $2")
        .bind(id)
        .bind(org_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await
}

async fn delete_preflight(
    storage: ProjectReads,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(session_id)) = path else {
        return not_found(request.headers());
    };
    match find_session(&storage.pool, storage.integrations, &session_id).await {
        Ok(Some(session)) if session.user_id == LOCAL => {
            match retire_session(&storage.pool, &session.org_id, &session.id, &session_id).await {
                Ok(()) => native_json(StatusCode::OK, json!({"removed": true}), request.headers()),
                Err(error) => {
                    internal_error(request.headers(), "Native session deletion failed", &error)
                }
            }
        }
        Ok(_) => not_found(request.headers()),
        Err(error) => internal_error(
            request.headers(),
            "Native session deletion preflight failed",
            &error,
        ),
    }
}

pub(super) async fn delete(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    delete_preflight(storage, path, request).await
}

pub(super) async fn owner(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_found();
    }
    let Ok(Path(session_id)) = path else {
        return not_found(request.headers());
    };
    let integrations = storage.integrations;
    let (parts, body) = match read_json(request).await {
        Ok(parsed) => parsed,
        Err((parts, StatusCode::PAYLOAD_TOO_LARGE)) => {
            return error_response(
                &parts.headers,
                "Request body too large",
                StatusCode::PAYLOAD_TOO_LARGE,
            );
        }
        Err((parts, _)) => {
            return error_response(&parts.headers, "Invalid JSON body", StatusCode::BAD_REQUEST);
        }
    };
    if body
        .get("expectedOwnerId")
        .and_then(Value::as_str)
        .is_none_or(|value| value.trim().is_empty())
    {
        return error_response(
            &parts.headers,
            "Invalid expectedOwnerId",
            StatusCode::BAD_REQUEST,
        );
    }
    let session = match find_session(&storage.pool, integrations, &session_id).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found(&parts.headers),
        Err(error) => {
            return internal_error(
                &parts.headers,
                "Native session ownership preflight failed",
                &error,
            );
        }
    };
    let readable = session.user_id == LOCAL
        || (session.visibility == "org" && session.factory_project_id.is_some());
    if !readable {
        return not_found(&parts.headers);
    }
    if session.user_id == LOCAL {
        return native_json(
            StatusCode::OK,
            json!({"session": session.value}),
            &parts.headers,
        );
    }
    if session.factory_project_id.is_none() {
        return error_response(
            &parts.headers,
            "This session isn't linked to a Factory, so it can't change owner.",
            StatusCode::CONFLICT,
        );
    }
    match run_bound(&storage.pool, &session, &session_id).await {
        Ok(true) => error_response(
            &parts.headers,
            "Only user sessions can change owner",
            StatusCode::CONFLICT,
        ),
        Ok(false)
            if session.branch.starts_with("slack/") || session.origin_session_id.is_some() =>
        {
            error_response(
                &parts.headers,
                "Only user sessions can change owner",
                StatusCode::CONFLICT,
            )
        }
        Ok(false) => {
            match transfer_owner(
                &storage.pool,
                integrations,
                &session,
                &session_id,
                body.get("expectedOwnerId")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
            .await
            {
                Ok(OwnerTransfer::Transferred) => {
                    let expected_owner_id = body
                        .get("expectedOwnerId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let session_id_str = session
                        .value
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let session_title = session
                        .value
                        .get("title")
                        .and_then(Value::as_str)
                        .map(String::from);
                    let project_repo_id = session
                        .value
                        .get("projectRepositoryId")
                        .and_then(Value::as_str)
                        .map(String::from);
                    if let Err(error) = record_owner_transfer_audit(
                        &storage.pool,
                        OwnerTransferAudit {
                            org_id: session.org_id.clone(),
                            actor_id: LOCAL.to_owned(),
                            session_db_id: session_id_str,
                            session_title,
                            session_branch: session.branch.clone(),
                            expected_owner_id,
                            new_owner_id: LOCAL.to_owned(),
                            factory_project_id: session.factory_project_id.clone(),
                            project_repository_id: project_repo_id,
                        },
                    )
                    .await
                    {
                        eprintln!("Native session ownership audit record failed: {error}");
                    }
                    match find_session(&storage.pool, integrations, &session_id).await {
                        Ok(Some(updated)) => native_json(
                            StatusCode::OK,
                            json!({"session": updated.value}),
                            &parts.headers,
                        ),
                        Ok(None) => not_found(&parts.headers),
                        Err(error) => internal_error(
                            &parts.headers,
                            "Native session ownership result lookup failed",
                            &error,
                        ),
                    }
                }
                Ok(OwnerTransfer::Conflict) => {
                    match find_session(&storage.pool, integrations, &session_id).await {
                        Ok(Some(current)) if current.user_id == LOCAL => {
                            owner_session_response(&parts.headers, &current.value)
                        }
                        Ok(Some(current)) => native_json(
                            StatusCode::CONFLICT,
                            json!({
                                "error": "Someone else owns this session now",
                                "reason": "stale_owner",
                                "currentOwnerId": current.user_id
                            }),
                            &parts.headers,
                        ),
                        Ok(None) => not_found(&parts.headers),
                        Err(error) => internal_error(
                            &parts.headers,
                            "Native session ownership conflict lookup failed",
                            &error,
                        ),
                    }
                }
                Err(error) => internal_error(
                    &parts.headers,
                    "Native session ownership transfer failed",
                    &error,
                ),
            }
        }
        Err(error) => internal_error(
            &parts.headers,
            "Native session ownership lock lookup failed",
            &error,
        ),
    }
}

enum VisibilityFailure {
    NotFound,
    Refused(&'static str),
    Storage(sqlx::Error),
}

async fn visibility_preflight(
    pool: &PgPool,
    integrations: &[&str],
    session_id: &str,
    target: &str,
) -> Result<Session, VisibilityFailure> {
    let session = find_session(pool, integrations, session_id)
        .await
        .map_err(VisibilityFailure::Storage)?
        .ok_or(VisibilityFailure::NotFound)?;
    if session.user_id != LOCAL {
        return Err(VisibilityFailure::NotFound);
    }
    if session.branch.starts_with("slack/") {
        return Err(VisibilityFailure::Refused(
            "Only user sessions can change visibility",
        ));
    }
    if run_bound(pool, &session, session_id)
        .await
        .map_err(VisibilityFailure::Storage)?
    {
        return Err(VisibilityFailure::Refused(
            "Only user sessions can change visibility",
        ));
    }
    if target == "org" && session.factory_project_id.is_none() {
        return Err(VisibilityFailure::Refused(
            "This session isn't linked to a Factory, so it can't be shared.",
        ));
    }
    Ok(session)
}

/// The threads `listFactorySessionThreads` (session-threads.js:91-104) returns for a session just
/// transferred to `LOCAL`. Its owner is `LOCAL` after the transfer (base.js:1268-1290, the row
/// returned is the updated one), and visibility is `org`, so the Factory's resource is allowed.
/// Slack, side-session and run-bound sessions never reach this path (refused before the transfer).
async fn session_signal_threads(
    connection: &mut sqlx::PgConnection,
    session: &Session,
    session_id: &str,
) -> Result<Vec<SignalThread>, sqlx::Error> {
    let own = sqlx::query_as::<_, (String, String)>(
        "SELECT id, \"resourceId\" FROM mastra_threads WHERE id = $1",
    )
    .bind(session_id)
    .fetch_optional(&mut *connection)
    .await?;
    let project = session.factory_project_id.as_deref();
    // session-threads.js:55-63 (memoryResourceOf): own thread's resource when allowed, else the Factory's.
    let resource_id = match own.as_ref().map(|(_, resource)| resource.as_str()) {
        Some(resource)
            if !resource.is_empty()
                && ([session_id, LOCAL].contains(&resource) || Some(resource) == project) =>
        {
            resource.to_owned()
        }
        _ => project.unwrap_or(LOCAL).to_owned(),
    };
    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Some((id, resource)) = own.filter(|(_, resource)| *resource == resource_id) {
        candidates.push((id, resource));
    }
    let stamped = sqlx::query_as::<_, (String, String)>(
        "SELECT id, \"resourceId\" FROM mastra_threads \
         WHERE \"resourceId\" = $1 AND metadata::jsonb @> jsonb_build_object('factorySessionId', $2)",
    )
    .bind(&resource_id)
    .bind(session_id)
    .fetch_all(&mut *connection)
    .await?;
    let legacy = sqlx::query_as::<_, (String, String)>(
        "SELECT id, \"resourceId\" FROM mastra_threads WHERE \"resourceId\" = $1",
    )
    .bind(session_id)
    .fetch_all(&mut *connection)
    .await?;
    candidates.extend(stamped);
    candidates.extend(legacy);
    let mut seen = std::collections::HashSet::new();
    Ok(candidates
        .into_iter()
        .filter(|(id, _)| seen.insert(id.clone()))
        .map(|(id, resource_id)| SignalThread { id, resource_id })
        .collect())
}

/// Collects the messages `mark_owner_change` builds so they can be written with sqlx.
#[derive(Default)]
struct CollectedMessages(std::cell::RefCell<Vec<Value>>);

impl MessageStore for CollectedMessages {
    fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError> {
        self.0.borrow_mut().extend_from_slice(messages);
        Ok(())
    }
}

/// Writes the owner-change signals as `saveMessages` does (@mastra/pg saveMessages): one
/// `mastra_messages` row per signal, then `updatedAt` on each thread it touched.
async fn write_owner_signals(
    connection: &mut sqlx::PgConnection,
    threads: &[SignalThread],
) -> Result<(), sqlx::Error> {
    if threads.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT gen_random_uuid()::text FROM generate_series(1, $1)")
            .bind(i64::try_from(threads.len()).unwrap_or_default())
            .fetch_all(&mut *connection)
            .await?;
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let author = Author {
        id: LOCAL.to_owned(),
        name: None,
    };
    let store = CollectedMessages::default();
    let mut ids = ids.into_iter();
    mark_owner_change(
        &store,
        threads,
        &author,
        || ids.next().unwrap_or_default(),
        &created_at,
    )
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    for message in store.0.into_inner() {
        sqlx::query(
            r#"INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
               VALUES ($1,$2,$3,$4,$5,COALESCE($6::timestamptz,NOW()),COALESCE($6::timestamptz,NOW()),$7)"#,
        )
        .bind(message.get("id").and_then(Value::as_str).unwrap_or_default())
        .bind(message.get("threadId").and_then(Value::as_str).unwrap_or_default())
        .bind(message.get("content").map(Value::to_string).unwrap_or_default())
        .bind(message.get("role").and_then(Value::as_str).unwrap_or_default())
        .bind(message.get("type").and_then(Value::as_str).unwrap_or_default())
        .bind(message.get("createdAt").and_then(Value::as_str))
        .bind(message.get("resourceId").and_then(Value::as_str).unwrap_or_default())
        .execute(&mut *connection)
        .await?;
    }
    for thread in threads {
        sqlx::query(
            r#"UPDATE mastra_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1"#,
        )
        .bind(&thread.id)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

async fn update_visibility(
    pool: &PgPool,
    integrations: &[&str],
    session: &Session,
    session_id: &str,
    target: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar::<_, Value>(
        "UPDATE source_control_sessions s SET visibility = $2, \
         updated_at = date_trunc('milliseconds', clock_timestamp()) \
         WHERE s.session_id = $1 AND s.user_id = $3 AND s.org_id = $4 \
           AND EXISTS (SELECT 1 FROM factory_project_repositories l \
             JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
             WHERE l.id = s.project_repository_id::uuid AND c.integration_id = ANY($5)) \
         RETURNING jsonb_build_object( \
           'id', s.id, 'sessionId', s.session_id, 'projectRepositoryId', s.project_repository_id, \
           'factoryProjectId', s.factory_project_id, 'orgId', s.org_id, 'userId', s.user_id, \
           'branch', s.branch, 'title', s.title, \
           'visibility', CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END, \
           'originSessionId', s.origin_session_id, 'originThreadId', s.origin_thread_id, \
           'originMutedAt', to_char(s.origin_muted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
           'baseBranch', s.base_branch, 'sandboxId', s.sandbox_id, 'sandboxWorkdir', s.sandbox_workdir, \
           'materializedAt', to_char(s.materialized_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
           'firstMessageAt', to_char(s.first_message_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
           'firstMeaningfulExecAt', to_char(s.first_meaningful_exec_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
           'createdAt', to_char(s.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), \
           'updatedAt', to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'))",
    )
    .bind(session_id)
    .bind(target)
    .bind(LOCAL)
    .bind(&session.org_id)
    .bind(integrations)
    .fetch_optional(pool)
    .await
}

enum VisibilityMutation {
    ActiveRun,
    Missing,
    Updated(Value),
}

async fn mutate_visibility(
    pool: &PgPool,
    integrations: &[&str],
    live_runs: &LiveRunRegistry,
    session: &Session,
    session_id: &str,
    target: &str,
) -> Result<VisibilityMutation, sqlx::Error> {
    let user_id = session.user_id.as_str();
    let project = session.factory_project_id.as_deref();
    let resource_id = if target == "org" {
        project.unwrap_or(user_id)
    } else {
        user_id
    };
    let thread_ids =
        thread_move::threads_to_move(pool, user_id, project, session_id, resource_id).await?;
    if live_runs.any_blocking_run(&thread_ids)
        || thread_move::any_active_run(pool, &thread_ids).await?
    {
        return Ok(VisibilityMutation::ActiveRun);
    }
    if target == "private" {
        thread_move::move_threads(pool, &thread_ids, user_id).await?;
    }
    let Some(value) = update_visibility(pool, integrations, session, session_id, target).await?
    else {
        if target == "private" {
            thread_move::move_threads(pool, &thread_ids, project.unwrap_or(user_id)).await?;
        }
        return Ok(VisibilityMutation::Missing);
    };
    if target == "org" {
        thread_move::move_threads(pool, &thread_ids, resource_id).await?;
    }
    Ok(VisibilityMutation::Updated(value))
}

pub(super) async fn visibility(
    Extension(storage): Extension<ProjectReads>,
    Extension(live_runs): Extension<Arc<LiveRunRegistry>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::PUT {
        return method_not_found();
    }
    let Ok(Path(session_id)) = path else {
        return not_found(request.headers());
    };
    let integrations = storage.integrations;
    let (parts, body) = match read_json(request).await {
        Ok(parsed) => parsed,
        Err((parts, _)) => {
            return error_response(
                &parts.headers,
                "visibility must be 'private' or 'org'",
                StatusCode::BAD_REQUEST,
            );
        }
    };
    let Some(visibility @ ("private" | "org")) = body.get("visibility").and_then(Value::as_str)
    else {
        return error_response(
            &parts.headers,
            "visibility must be 'private' or 'org'",
            StatusCode::BAD_REQUEST,
        );
    };
    let session =
        match visibility_preflight(&storage.pool, integrations, &session_id, visibility).await {
            Ok(session) => session,
            Err(VisibilityFailure::NotFound) => return not_found(&parts.headers),
            Err(VisibilityFailure::Refused(message)) => {
                return error_response(&parts.headers, message, StatusCode::CONFLICT);
            }
            Err(VisibilityFailure::Storage(error)) => {
                return internal_error(
                    &parts.headers,
                    "Native session visibility preflight failed",
                    &error,
                );
            }
        };
    match mutate_visibility(
        &storage.pool,
        integrations,
        &live_runs,
        &session,
        &session_id,
        visibility,
    )
    .await
    {
        Ok(VisibilityMutation::ActiveRun) => error_response(
            &parts.headers,
            "Wait for the session to finish its run before changing visibility",
            StatusCode::CONFLICT,
        ),
        Ok(VisibilityMutation::Missing) => not_found(&parts.headers),
        Ok(VisibilityMutation::Updated(value)) => {
            native_json(StatusCode::OK, json!({"session": value}), &parts.headers)
        }
        Err(error) => internal_error(
            &parts.headers,
            "Native session visibility update failed",
            &error,
        ),
    }
}

const RECREATE_UNAVAILABLE: &str = "Recreating sandboxes is not available on this server.";

/// source-control-sessions.js (`POST .../sandbox/recreate`). `sessionManagePermission` answers
/// 404 across organizations and for another user's private session. Everything else is allowed:
/// the owner, or an organization admin, and `LocalFactoryAuth.isOrganizationAdmin` is true for
/// the local user in the local organization. Scarlett's sandbox provider is `local`, so
/// `sandboxRecreateSupported` is false and the original then answers 503 without changing state.
pub(super) async fn sandbox_recreate(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_found();
    }
    let Ok(Path(session_id)) = path else {
        return not_found(request.headers());
    };
    let session = match find_session(&storage.pool, storage.integrations, &session_id).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found(request.headers()),
        Err(error) => {
            return internal_error(
                request.headers(),
                "Native sandbox recreate preflight failed",
                &error,
            );
        }
    };
    if session.org_id != LOCAL || (session.user_id != LOCAL && session.visibility == "private") {
        return not_found(request.headers());
    }
    error_response(
        request.headers(),
        RECREATE_UNAVAILABLE,
        StatusCode::SERVICE_UNAVAILABLE,
    )
}

const START_FORBIDDEN: &str =
    "Only the session's owner or an organization admin can start its sandbox.";

/// `LocalFactoryAuth.isOrganizationAdmin` (local-auth.js:54-57): the local user administers the
/// local organization and no other.
struct LocalAdmin;

impl OrgAdminCheck for LocalAdmin {
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError> {
        Ok(org_id == LOCAL)
    }
}

/// `queryThreadById` (session-threads.js:23): the session's own thread, whose id is the session id.
async fn own_thread(pool: &PgPool, session_id: &str) -> Result<Option<Thread>, sqlx::Error> {
    let row = sqlx::query_as::<_, (String, Option<String>, f64)>(
        "SELECT id, \"resourceId\", (extract(epoch from COALESCE(\"updatedAtZ\", \"updatedAt\")) * 1000)::float8 \
         FROM mastra_threads WHERE id = $1",
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, resource_id, updated_at_ms)| Thread {
        id,
        resource_id,
        updated_at_ms: updated_at_ms as i64,
    }))
}

/// `sessionMemoryResourceId` (session-threads.js:22-25), resolved only for a session that is not live.
async fn start_memory_resource(
    pool: &PgPool,
    session: &Session,
    session_id: &str,
) -> Result<String, sqlx::Error> {
    let own = own_thread(pool, session_id).await?;
    let run_bound = run_bound(pool, session, session_id).await?;
    let identity = SessionIdentity {
        session_id: session_id.to_owned(),
        user_id: session.user_id.clone(),
        factory_project_id: session.factory_project_id.clone(),
        branch: Some(session.branch.clone()),
        origin_session_id: session.origin_session_id.clone(),
        visibility: if session.visibility == "private" {
            Visibility::Private
        } else {
            Visibility::Org
        },
    };
    Ok(memory_resource_of(&identity, own.as_ref(), run_bound))
}

/// source-control-sessions.js (`POST .../sandbox/start`). `sessionManagePermission` decides who
/// may start the sandbox: the owner, or an organization admin on an org-visible session. A session
/// that is not live is opened on its thread first, then its sandbox starts.
pub(super) async fn sandbox_start(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_found();
    }
    let Ok(Path(session_id)) = path else {
        return not_found(request.headers());
    };
    let session = match find_session(&storage.pool, storage.integrations, &session_id).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found(request.headers()),
        Err(error) => {
            return internal_error(
                request.headers(),
                "Native sandbox start preflight failed",
                &error,
            );
        }
    };
    let gated = GatedSession {
        org_id: &session.org_id,
        user_id: &session.user_id,
        visibility: &session.visibility,
    };
    match session_manage_permission(
        Tenant {
            org_id: LOCAL,
            user_id: LOCAL,
        },
        gated,
        &LocalAdmin,
    ) {
        Ok(ManagePermission::Allowed) => {}
        Ok(ManagePermission::NotFound) => return not_found(request.headers()),
        Ok(ManagePermission::Forbidden) => {
            return error_response(request.headers(), START_FORBIDDEN, StatusCode::FORBIDDEN);
        }
        Err(error) => {
            return error_response(
                request.headers(),
                &error.0,
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    }
    let memory = if storage.sessions.get_session(&session_id).is_some() {
        None
    } else {
        Some(
            start_memory_resource(&storage.pool, &session, &session_id)
                .await
                .map_err(|error| HostError(error.to_string())),
        )
    };
    let start = StartSession {
        session_id: session_id.clone(),
        org_id: session.org_id.clone(),
        user_id: session.user_id.clone(),
        factory_project_id: session.factory_project_id.clone(),
        project_repository_id: session.value["projectRepositoryId"]
            .as_str()
            .map(str::to_owned),
        sandbox_available: storage.version_control_configured,
    };
    let (status, body) = start_session_sandbox(
        storage.sessions.clone(),
        storage.pool.clone(),
        memory,
        start,
    )
    .await
    .response();
    native_json(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        body,
        request.headers(),
    )
}
