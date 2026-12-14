use super::factory_request_gate::local_request;
use super::factory_source_control_reads::date_string;
use super::factory_source_control_session_create::{
    CreateError, NewSession, by_session_id, create_with_thread, parse_create_body,
};
use super::{ProjectReads, native_json};
use axum::{
    Extension,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Utc};
use dev::session_runtime::{SessionError, SessionRegistry, SessionSpec};
use factory_live_sessions::session_sandbox_start::HostError;
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgExecutor, PgPool};
use std::path::PathBuf;

pub(super) struct Tenant {
    pub(super) org: &'static str,
    pub(super) user: &'static str,
}

pub(super) const LOCAL_TENANT: Tenant = Tenant {
    org: "local",
    user: "local",
};

const REPOSITORY: &str = "SELECT pr.id::text AS id, COALESCE(pr.branch, r.default_branch) AS default_branch, \
c.factory_project_id FROM factory_project_repositories pr \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
JOIN source_control_installations i ON i.id::text = c.installation_id \
JOIN source_control_repositories r ON r.id::text = pr.repository_id AND r.installation_id = c.installation_id \
WHERE pr.id = $2::uuid AND i.org_id = $1 AND i.integration_id = c.integration_id AND c.integration_id = ANY($3) \
AND EXISTS (SELECT 1 FROM factory_projects p WHERE p.id::text = c.factory_project_id AND p.org_id = $1)";
pub(super) const SESSION_COLUMNS: &str = "s.id::text AS id, s.session_id, s.project_repository_id, s.factory_project_id, \
s.org_id, s.user_id, s.branch, s.title, s.visibility, s.origin_session_id, s.origin_thread_id, s.origin_muted_at, \
s.base_branch, s.sandbox_id, s.sandbox_workdir, s.materialized_at, s.first_message_at, \
s.first_meaningful_exec_at, s.created_at, s.updated_at";

#[derive(FromRow)]
pub(super) struct Repository {
    pub(super) id: String,
    pub(super) default_branch: String,
    pub(super) factory_project_id: String,
}

#[derive(FromRow)]
pub(super) struct Session {
    id: String,
    pub(super) session_id: String,
    pub(super) project_repository_id: Option<String>,
    pub(super) factory_project_id: Option<String>,
    pub(super) org_id: String,
    pub(super) user_id: String,
    pub(super) branch: String,
    title: Option<String>,
    visibility: Option<String>,
    origin_session_id: Option<String>,
    origin_thread_id: Option<String>,
    origin_muted_at: Option<DateTime<Utc>>,
    base_branch: String,
    sandbox_id: Option<String>,
    sandbox_workdir: Option<String>,
    materialized_at: Option<DateTime<Utc>>,
    first_message_at: Option<DateTime<Utc>>,
    first_meaningful_exec_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub(super) enum Lookup<T> {
    Found(T),
    Missing,
    Malformed,
}

fn is_private(session: &Session) -> bool {
    session.visibility.as_deref() == Some("private")
}

fn is_pg_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    let braced = bytes.first() == Some(&b'{');
    let mut at = usize::from(braced);
    for group in 0..16 {
        let Some(&[high, low]) = bytes.get(at..at + 2) else {
            return false;
        };
        if !high.is_ascii_hexdigit() || !low.is_ascii_hexdigit() {
            return false;
        }
        at += 2;
        if group % 2 == 1 && group < 15 && bytes.get(at) == Some(&b'-') {
            at += 1;
        }
    }
    if braced {
        if bytes.get(at) != Some(&b'}') {
            return false;
        }
        at += 1;
    }
    at == bytes.len()
}

pub(super) async fn project_repository(
    executor: impl PgExecutor<'_>,
    integrations: &[&str],
    tenant: &Tenant,
    id: &str,
) -> Result<Lookup<Repository>, sqlx::Error> {
    if !is_pg_uuid(id) {
        return Ok(Lookup::Malformed);
    }
    let found = sqlx::query_as::<_, Repository>(REPOSITORY)
        .bind(tenant.org)
        .bind(id)
        .bind(integrations)
        .fetch_optional(executor)
        .await?;
    Ok(found.map_or(Lookup::Missing, Lookup::Found))
}

pub(super) fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message":"Internal server error"}),
        headers,
    )
}

pub(super) fn malformed_id(id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({
            "error": "internal_error",
            "message": format!("invalid input syntax for type uuid: \"{id}\""),
        }),
        headers,
    )
}

async fn sessions(
    pool: &PgPool,
    integrations: &[&str],
    tenant: &Tenant,
    id: &str,
) -> Result<Lookup<Value>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let repository = match project_repository(&mut *tx, integrations, tenant, id).await? {
        Lookup::Found(repository) => repository,
        Lookup::Missing => return Ok(Lookup::Missing),
        Lookup::Malformed => return Ok(Lookup::Malformed),
    };
    let rows = sqlx::query_as::<_, Session>(&format!(
        "SELECT {SESSION_COLUMNS} FROM source_control_sessions s WHERE s.project_repository_id = $1"
    ))
    .bind(&repository.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let listed = rows
        .iter()
        .filter(|session| !is_private(session) || session.user_id == tenant.user)
        .map(wire)
        .collect::<Vec<_>>();
    Ok(Lookup::Found(json!({ "sessions": listed })))
}

pub(super) fn session_json(session: &Session) -> Value {
    json!({
        "id": session.id,
        "sessionId": session.session_id,
        "projectRepositoryId": session.project_repository_id,
        "factoryProjectId": session.factory_project_id,
        "orgId": session.org_id,
        "userId": session.user_id,
        "branch": session.branch,
        "title": session.title,
        "visibility": if is_private(session) { "private" } else { "org" },
        "originSessionId": session.origin_session_id,
        "originThreadId": session.origin_thread_id,
        "originMutedAt": session.origin_muted_at.as_ref().map(date_string),
        "baseBranch": session.base_branch,
        "sandboxId": session.sandbox_id,
        "sandboxWorkdir": session.sandbox_workdir,
        "materializedAt": session.materialized_at.as_ref().map(date_string),
        "firstMessageAt": session.first_message_at.as_ref().map(date_string),
        "firstMeaningfulExecAt": session.first_meaningful_exec_at.as_ref().map(date_string),
        "createdAt": date_string(&session.created_at),
        "updatedAt": date_string(&session.updated_at),
    })
}

pub(super) fn wire(session: &Session) -> Value {
    let mut body = session_json(session);
    if session.user_id.starts_with("factory-project:") {
        body["owner"] = json!({ "id": session.user_id, "name": "Factory" });
    }
    body
}

pub(super) async fn source_control_sessions(
    Extension(storage): Extension<ProjectReads>,
    Path(project_repository_id): Path<String>,
    request: Request,
) -> Response {
    if !local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized", "reason": "auth_required"}),
            request.headers(),
        );
    }
    match sessions(
        &storage.pool,
        storage.integrations,
        &LOCAL_TENANT,
        &project_repository_id,
    )
    .await
    {
        Ok(Lookup::Found(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Lookup::Missing) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project repository not found" }),
            request.headers(),
        ),
        Ok(Lookup::Malformed) => malformed_id(&project_repository_id, request.headers()),
        Err(error) => {
            eprintln!("Native source-control sessions read failed: {error}");
            internal_error(request.headers())
        }
    }
}

const BODY_LIMIT: usize = 16 * 1024 * 1024;

pub(super) async fn create_source_control_session(
    Extension(storage): Extension<ProjectReads>,
    Path(project_repository_id): Path<String>,
    request: Request,
) -> Response {
    if !local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized", "reason": "auth_required"}),
            request.headers(),
        );
    }
    let repository = match project_repository(
        &storage.pool,
        storage.integrations,
        &LOCAL_TENANT,
        &project_repository_id,
    )
    .await
    {
        Ok(Lookup::Found(repository)) => repository,
        Ok(Lookup::Missing) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({ "error": "Project repository not found" }),
                request.headers(),
            );
        }
        Ok(Lookup::Malformed) => return malformed_id(&project_repository_id, request.headers()),
        Err(error) => {
            eprintln!("Native source-control session create failed: {error}");
            return internal_error(request.headers());
        }
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
            headers,
        );
    };
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(&bytes) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid JSON body"}),
            headers,
        );
    };
    let draft = match parse_create_body(&body, &repository.default_branch, || {
        uuid::Uuid::new_v4().to_string()
    }) {
        Ok(draft) => draft,
        Err(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": message }),
                headers,
            );
        }
    };
    let (session_id, branch) = (draft.session_id.as_str(), draft.branch.as_str());
    let requested = draft.requested_session_id.is_some();
    if requested {
        match by_session_id(&storage.pool, session_id).await {
            Ok(Some(existing)) if differs(&existing, &repository.id, branch) => {
                return conflict(headers);
            }
            Ok(Some(existing)) => {
                return answer(&storage.pool, &storage.sessions, &existing, headers).await;
            }
            Ok(None) => {}
            Err(error) => return database_failure(&error, headers),
        }
    }
    if requested {
        let expected_resource = if draft.visibility == "private" {
            LOCAL_TENANT.user
        } else {
            repository.factory_project_id.as_str()
        };
        match mastra_pg::mastra_memory::get_thread_resource_id(&storage.pool, session_id).await {
            Ok(Some(existing_resource)) if existing_resource != expected_resource => {
                return conflict(headers);
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("Native source-control thread scope lookup failed: {error}");
                return internal_error(headers);
            }
        }
    }
    let new = NewSession {
        session_id,
        project_repository_id: &repository.id,
        factory_project_id: &repository.factory_project_id,
        org_id: LOCAL_TENANT.org,
        user_id: LOCAL_TENANT.user,
        branch,
        base_branch: &draft.base_branch,
        title: draft.title.as_deref(),
        visibility: draft.visibility,
    };
    let metadata = session_thread_metadata(
        LOCAL_TENANT.user,
        &super::factory_mastra_api_agent_controller::build_model(),
        detect_project_root(std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))).await,
    );
    let session =
        match create_with_thread(&storage.pool, &new, Utc::now(), &metadata, requested).await {
            Err(CreateError::ThreadScopeConflict(_)) => return conflict(headers),
            Ok(session) => session,
            Err(error) => {
                eprintln!("Native source-control session create failed: {error}");
                return internal_error(headers);
            }
        };
    if requested && (differs(&session, &repository.id, branch) || session.session_id != session_id)
    {
        return conflict(headers);
    }
    answer(&storage.pool, &storage.sessions, &session, headers).await
}

fn differs(session: &Session, repository_id: &str, branch: &str) -> bool {
    session.project_repository_id.as_deref() != Some(repository_id)
        || session.org_id != LOCAL_TENANT.org
        || session.user_id != LOCAL_TENANT.user
        || session.branch != branch
}

fn conflict(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error": "Session ID conflict"}),
        headers,
    )
}

fn database_failure(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native source-control session create failed: {error}");
    internal_error(headers)
}

async fn answer(
    pool: &PgPool,
    registry: &SessionRegistry,
    session: &Session,
    headers: &HeaderMap,
) -> Response {
    if let Err(error) = start_conversation(pool, registry, session).await {
        eprintln!("Native source-control session start failed: {error}");
        return internal_error(headers);
    }
    let mut body = session_json(session);
    body["capabilities"] = json!({
        "recreateSandbox": false,
        "takeOwnership": false,
        "switchModel": true,
    });
    native_json(StatusCode::OK, json!({ "session": body }), headers)
}

async fn start_conversation(
    pool: &PgPool,
    registry: &SessionRegistry,
    session: &Session,
) -> Result<(), SessionError> {
    let factory = session.factory_project_id.as_deref();
    let resource_id = match factory {
        Some(factory) if !is_private(session) => factory,
        _ => session.user_id.as_str(),
    };
    let metadata = session_thread_metadata(
        &session.user_id,
        &super::factory_mastra_api_agent_controller::build_model(),
        detect_project_root(std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))).await,
    );
    mastra_pg::mastra_memory::ensure_thread_with_metadata(
        pool,
        &session.session_id,
        resource_id,
        &metadata,
    )
    .await
    .map_err(|error| SessionError::Host(HostError(error.to_string())))?;
    let live = registry.create_session(SessionSpec {
        id: session.session_id.clone(),
        owner_id: session.user_id.clone(),
        resource_id: resource_id.to_owned(),
        resource_explicit: true,
        org_id: Some(session.org_id.clone()),
        thread_id: Some(session.session_id.clone()),
        project_id: None,
        initial_state: Map::new(),
    })?;
    if let Some(factory) = factory {
        let mut updates = Map::new();
        updates.insert("factoryProjectId".to_owned(), json!(factory));
        if let Some(repository) = &session.project_repository_id {
            updates.insert("projectRepositoryId".to_owned(), json!(repository));
        }
        live.state().merge(updates);
    }
    Ok(())
}

async fn detect_project_root(cwd: PathBuf) -> PathBuf {
    detect_project_root_with_git(cwd, PathBuf::from("git")).await
}

async fn detect_project_root_with_git(cwd: PathBuf, git: PathBuf) -> PathBuf {
    let absolute = if cwd.is_absolute() {
        cwd
    } else {
        std::env::current_dir()
            .map(|current| current.join(&cwd))
            .unwrap_or(cwd)
    };
    let fallback = absolute.clone();
    tokio::task::spawn_blocking(move || {
        let output = |args: &[&str]| {
            std::process::Command::new(&git)
                .args(args)
                .current_dir(&absolute)
                .output()
                .ok()
                .filter(|result| result.status.success())
                .map(|result| String::from_utf8_lossy(&result.stdout).trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        if output(&["rev-parse", "--git-dir"]).is_some() {
            output(&["rev-parse", "--show-toplevel"])
                .map(PathBuf::from)
                .unwrap_or(absolute)
        } else {
            absolute
        }
    })
    .await
    .unwrap_or(fallback)
}

fn session_thread_metadata(owner: &str, model: &str, project_path: PathBuf) -> Value {
    Value::Object(Map::from_iter([
        (
            "currentModeId".to_owned(),
            Value::String("build".to_owned()),
        ),
        ("currentModelId".to_owned(), Value::String(model.to_owned())),
        ("modelPersistenceVersion".to_owned(), json!(2)),
        ("ownerId".to_owned(), Value::String(owner.to_owned())),
        ("createdBy".to_owned(), Value::String(owner.to_owned())),
        (
            "projectPath".to_owned(),
            Value::String(project_path.to_string_lossy().into_owned()),
        ),
    ]))
}

#[cfg(test)]
mod tests {
    use super::super::factory_source_control_session_create::{
        CreateError, NewSession, create_with_thread,
    };
    use super::{detect_project_root, detect_project_root_with_git, session_thread_metadata};
    use axum::{Extension, body::Body, extract::Path, http::Request};
    use serde_json::Value;
    use serde_json::json;
    use sqlx::{ConnectOptions, Connection, PgConnection, postgres::PgPoolOptions};
    use std::{
        error::Error,
        path::PathBuf,
        str::FromStr,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn source_derived_thread_metadata_keeps_factory_identity_and_model_keys() {
        let metadata = session_thread_metadata(
            "user-a",
            "openai/gpt-5.6-sol",
            PathBuf::from("/workspace/project"),
        );
        assert_eq!(
            metadata,
            json!({
                "currentModeId":"build",
                "currentModelId":"openai/gpt-5.6-sol",
                "modelPersistenceVersion":2,
                "ownerId":"user-a",
                "createdBy":"user-a",
                "projectPath":"/workspace/project"
            })
        );
        assert!(metadata.get("factorySessionId").is_none());
    }

    #[tokio::test]
    async fn project_path_matches_nested_git_root_and_non_repository_cwd()
    -> Result<(), Box<dyn Error>> {
        let temporary = tempfile::tempdir()?;
        let repository = temporary.path().join("repository");
        let nested = repository.join("nested").join("project");
        std::fs::create_dir_all(&nested)?;
        let initialized = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repository)
            .status()?;
        assert!(initialized.success());
        assert_eq!(
            detect_project_root(nested).await,
            repository.canonicalize()?
        );

        let outside = temporary.path().join("outside");
        std::fs::create_dir_all(&outside)?;
        assert_eq!(detect_project_root(outside.clone()).await, outside);
        Ok(())
    }

    #[tokio::test]
    async fn project_path_falls_back_when_git_is_unavailable() -> Result<(), Box<dyn Error>> {
        let temporary = tempfile::tempdir()?;
        let cwd = temporary.path().to_path_buf();
        let unavailable_git = temporary.path().join("missing-git");
        assert_eq!(
            detect_project_root_with_git(cwd.clone(), unavailable_git).await,
            cwd
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires SCARLETT_PG_TEST_URL pointing to the authorized disposable PostgreSQL lab"]
    async fn source_control_creation_persists_scoped_thread_and_retries_idempotently()
    -> Result<(), Box<dyn Error + Send + Sync>> {
        let base_url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let options = sqlx::postgres::PgConnectOptions::from_str(&base_url)?;
        let database = format!(
            "scratch_source_control_session_{}_{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        let mut admin = PgConnection::connect_with(&options.clone().database("postgres")).await?;
        sqlx::query(&format!("CREATE DATABASE \"{database}\""))
            .execute(&mut admin)
            .await?;
        let db_url = options.database(&database).to_url_lossy().to_string();
        let outcome = async {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(&db_url)
                .await?;
            let mut connection = PgConnection::connect(&db_url).await?;
            crate::fresh_schema::ensure_public_schema(&mut connection).await?;
            sqlx::raw_sql(include_str!("project-storage-fixtures.sql"))
                .execute(&pool)
                .await?;
            sqlx::raw_sql(include_str!("source-control-sessions-fixtures.sql"))
                .execute(&pool)
                .await?;

            let mut storage =
                super::super::factory_mastra_api_agent_controller::test_support::storage_at(
                    &db_url,
                );
            storage.integrations = &["github", "gitlab"];
            let requested =
                json!({"sessionId":"52000000-0000-4000-8000-000000000001","title":"Requested"})
                    .to_string();
            let first = create_request(
                &storage,
                "e1000000-0000-4000-8000-000000000001",
                requested.clone(),
            )
            .await?;
            assert_eq!(first.0, axum::http::StatusCode::OK);
            assert_eq!(
                first.1["session"]["sessionId"],
                "52000000-0000-4000-8000-000000000001"
            );
            let retry = create_request(
                &storage,
                "e1000000-0000-4000-8000-000000000001",
                json!({"sessionId":"52000000-0000-4000-8000-000000000001"}).to_string(),
            )
            .await?;
            assert_eq!(retry, first);
            let changed_visibility = create_request(
                &storage,
                "e1000000-0000-4000-8000-000000000001",
                json!({"sessionId":"52000000-0000-4000-8000-000000000001","visibility":"private"}).to_string(),
            )
            .await?;
            assert_eq!(changed_visibility, first);

            let thread = sqlx::query_as::<_, (String, String, Value)>(
                "SELECT id, \"resourceId\", metadata FROM mastra_threads WHERE id = $1",
            )
            .bind("52000000-0000-4000-8000-000000000001")
            .fetch_one(&pool)
            .await?;
            assert_eq!(thread.0, "52000000-0000-4000-8000-000000000001");
            assert_eq!(thread.1, "a1000000-0000-4000-8000-000000000001");
            assert_eq!(thread.2["currentModeId"], "build");
            assert_eq!(thread.2["ownerId"], "local");
            assert_eq!(thread.2["createdBy"], "local");
            assert_eq!(
                thread.2["projectPath"],
                detect_project_root(std::env::current_dir()?)
                    .await
                    .to_string_lossy()
                    .to_string()
            );
            let thread_count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM mastra_threads WHERE id = $1")
                    .bind("52000000-0000-4000-8000-000000000001")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(thread_count, 1);

            let denied = create_request(
                &storage,
                "e1000000-0000-4000-8000-000000000004",
                json!({"sessionId":"52000000-0000-4000-8000-000000000001"}).to_string(),
            )
            .await?;
            assert_eq!(denied.0, axum::http::StatusCode::CONFLICT);
            let after_denial: (String, String, Value) = sqlx::query_as(
                "SELECT id, \"resourceId\", metadata FROM mastra_threads WHERE id = $1",
            )
            .bind("52000000-0000-4000-8000-000000000001")
            .fetch_one(&pool)
            .await?;
            assert_eq!(after_denial, thread);
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM source_control_sessions WHERE session_id=$1"
                )
                .bind("52000000-0000-4000-8000-000000000001")
                .fetch_one(&pool)
                .await?,
                1
            );

            let conflicting_metadata = json!({"keep":true});
            sqlx::query(
                "INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\") VALUES ($1,$2,'Existing',$3,NOW(),NOW())",
            )
            .bind("52000000-0000-4000-8000-000000000002")
            .bind("local")
            .bind(&conflicting_metadata)
            .execute(&pool)
            .await?;
            let cross_resource = create_request(
                &storage,
                "e1000000-0000-4000-8000-000000000001",
                json!({"sessionId":"52000000-0000-4000-8000-000000000002"}).to_string(),
            )
            .await?;
            assert_eq!(cross_resource.0, axum::http::StatusCode::CONFLICT);
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM source_control_sessions WHERE session_id=$1")
                    .bind("52000000-0000-4000-8000-000000000002")
                    .fetch_one(&pool)
                    .await?,
                0
            );
            let conflicting_thread: (String, String, Value) = sqlx::query_as(
                "SELECT id, \"resourceId\", metadata FROM mastra_threads WHERE id = $1",
            )
            .bind("52000000-0000-4000-8000-000000000002")
            .fetch_one(&pool)
            .await?;
            assert_eq!(conflicting_thread.1, "local");
            assert_eq!(conflicting_thread.2, conflicting_metadata);

            let other_owner: (String, String, String, String) = sqlx::query_as(
                "SELECT session_id, org_id, user_id, project_repository_id FROM source_control_sessions WHERE session_id=$1",
            )
            .bind("sess-other-private")
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM mastra_threads WHERE id=$1")
                    .bind("sess-other-private")
                    .fetch_one(&pool)
                    .await?,
                0
            );
            let collision_metadata = json!({"must-not-appear":true});
            let colliding_generated = create_with_thread(
                &pool,
                &NewSession {
                    session_id: "sess-other-private",
                    project_repository_id: "e1000000-0000-4000-8000-000000000001",
                    factory_project_id: "a1000000-0000-4000-8000-000000000001",
                    org_id: "local",
                    user_id: "local",
                    branch: "feature/generated-id-collision",
                    base_branch: "main",
                    title: None,
                    visibility: "org",
                },
                chrono::Utc::now(),
                &collision_metadata,
                false,
            )
            .await;
            assert!(matches!(
                colliding_generated,
                Err(CreateError::SessionIdConflict(ref id)) if id == "sess-other-private"
            ));
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM source_control_sessions WHERE session_id=$1")
                    .bind("sess-other-private")
                    .fetch_one(&pool)
                    .await?,
                1
            );
            let after_collision: (String, String, String, String) = sqlx::query_as(
                "SELECT session_id, org_id, user_id, project_repository_id FROM source_control_sessions WHERE session_id=$1",
            )
            .bind("sess-other-private")
            .fetch_one(&pool)
            .await?;
            assert_eq!(after_collision, other_owner);
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM mastra_threads WHERE id=$1")
                    .bind("sess-other-private")
                    .fetch_one(&pool)
                    .await?,
                0
            );

            let shared_thread_metadata = json!({
                "ownerId":"someone-else",
                "createdBy":"someone-else",
                "preserved":"shared-resource-thread"
            });
            sqlx::query(
                "INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\") VALUES ($1,$2,'Shared thread',$3,NOW(),NOW())",
            )
            .bind("52000000-0000-4000-8000-000000000004")
            .bind("a1000000-0000-4000-8000-000000000001")
            .bind(&shared_thread_metadata)
            .execute(&pool)
            .await?;
            let shared_resource = create_request(
                &storage,
                "e1000000-0000-4000-8000-000000000001",
                json!({
                    "sessionId":"52000000-0000-4000-8000-000000000004",
                    "branch":"feature/owner-metadata"
                })
                .to_string(),
            )
            .await?;
            assert_eq!(shared_resource.0, axum::http::StatusCode::OK);
            assert_eq!(
                shared_resource.1["session"]["sessionId"],
                "52000000-0000-4000-8000-000000000004"
            );
            let retained_metadata: Value = sqlx::query_scalar(
                "SELECT metadata FROM mastra_threads WHERE id=$1",
            )
            .bind("52000000-0000-4000-8000-000000000004")
            .fetch_one(&pool)
            .await?;
            assert_eq!(retained_metadata, shared_thread_metadata);

            sqlx::raw_sql(
                "CREATE FUNCTION source_session_thread_race() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock_shared(5200, 3); RETURN NEW; END $$; CREATE TRIGGER source_session_thread_race BEFORE INSERT ON source_control_sessions FOR EACH ROW EXECUTE FUNCTION source_session_thread_race()",
            )
            .execute(&pool)
            .await?;
            let mut lock_connection = PgConnection::connect(&db_url).await?;
            sqlx::query("SELECT pg_advisory_lock(5200, 3)")
                .execute(&mut lock_connection)
                .await?;
            let raced_storage = storage.clone();
            let route = tokio::spawn(async move {
                create_request(
                    &raced_storage,
                    "e1000000-0000-4000-8000-000000000001",
                    json!({"sessionId":"52000000-0000-4000-8000-000000000003"}).to_string(),
                )
                .await
            });
            let mut blocked = false;
            for _ in 0..500 {
                blocked = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=$1 AND wait_event='advisory' AND query ILIKE '%source_control_sessions%')",
                )
                .bind(&database)
                .fetch_one(&pool)
                .await?;
                if blocked {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            sqlx::query(
                "INSERT INTO mastra_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\") VALUES ($1,$2,'Concurrent owner',$3,NOW(),NOW())",
            )
            .bind("52000000-0000-4000-8000-000000000003")
            .bind("local")
            .bind(json!({"race":true}))
            .execute(&pool)
            .await?;
            sqlx::query("SELECT pg_advisory_unlock(5200, 3)")
                .execute(&mut lock_connection)
                .await?;
            let raced = route.await??;
            assert!(blocked, "route insert never reached the advisory lock");
            assert_eq!(raced.0, axum::http::StatusCode::CONFLICT);
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM source_control_sessions WHERE session_id=$1")
                    .bind("52000000-0000-4000-8000-000000000003")
                    .fetch_one(&pool)
                    .await?,
                0
            );
            let raced_thread = sqlx::query_as::<_, (String, String, Value)>(
                "SELECT id, \"resourceId\", metadata FROM mastra_threads WHERE id=$1",
            )
            .bind("52000000-0000-4000-8000-000000000003")
            .fetch_one(&pool)
            .await?;
            assert_eq!(raced_thread.1, "local");
            assert_eq!(raced_thread.2, json!({"race":true}));
            pool.close().await;
            Ok::<(), Box<dyn Error + Send + Sync>>(())
        }
        .await;
        sqlx::query(&format!(
            "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
        ))
        .execute(&mut admin)
        .await?;
        outcome
    }

    async fn create_request(
        storage: &super::super::ProjectReads,
        repository: &str,
        body: String,
    ) -> Result<(axum::http::StatusCode, Value), Box<dyn Error + Send + Sync>> {
        let request = Request::builder()
            .method("POST")
            .uri("/web/source-control/projects/sessions")
            .header("host", "127.0.0.1")
            .header("origin", "http://127.0.0.1")
            .header("content-type", "application/json")
            .body(Body::from(body))?;
        let response = super::create_source_control_session(
            Extension(storage.clone()),
            Path(repository.to_owned()),
            request,
        )
        .await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }
}
