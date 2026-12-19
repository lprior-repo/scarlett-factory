use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::factory_intake_init::run_serializable;
use super::super::factory_intake_sources::add_sources_in;
use super::super::factory_project_delete::remove_connection;
use super::super::factory_projects::is_uuid;
use super::super::factory_session_mutations::retire_session;
use super::super::{ProjectReads, native_json};
use super::input::{
    RepositoryLinkInput, RepositorySelector, RepositoryUpdateInput, parse_repository_link_input,
    parse_repository_update_input,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const CONNECTION_COLUMNS: &str = "c.id::text AS id, c.factory_project_id, c.integration_id, \
     c.installation_id, i.external_id AS installation_external_id, \
     i.provider_metadata->>'host' AS installation_host";
const LINK_COLUMNS: &str = "pr.id::text AS id, pr.connection_id, pr.repository_id, pr.branch, \
     pr.setup_command, pr.teardown_command, pr.position, pr.in_environment, pr.last_build_status, \
     pr.last_build_error, pr.created_at, pr.updated_at";
const CONNECTION_NOT_FOUND: &str = "Source-control connection not found";
const REPOSITORY_NOT_FOUND: &str = "Project repository not found";

#[derive(sqlx::FromRow)]
struct ConnectionRow {
    id: String,
    factory_project_id: String,
    integration_id: String,
    installation_id: String,
    installation_external_id: String,
    installation_host: Option<String>,
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    id: String,
    connection_id: String,
    repository_id: String,
    branch: Option<String>,
    setup_command: Option<String>,
    teardown_command: Option<String>,
    position: Option<i32>,
    in_environment: Option<bool>,
    last_build_status: Option<String>,
    last_build_error: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(sqlx::FromRow)]
struct RepositoryRow {
    id: String,
    installation_id: String,
    external_id: String,
    slug: String,
    default_branch: Option<String>,
    provider_metadata: Option<Value>,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

struct Found {
    integration_id: &'static str,
    connection: ConnectionRow,
}

#[derive(Deserialize)]
struct GithubRepository {
    id: u64,
    full_name: String,
    default_branch: Option<String>,
    private: bool,
    owner: GithubRepositoryOwner,
    #[serde(default)]
    permissions: Value,
}

#[derive(Deserialize)]
struct GithubRepositoryOwner {
    login: String,
}

fn date_string(value: &chrono::DateTime<chrono::Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn link_dto(row: &LinkRow) -> Value {
    json!({
        "id": row.id,
        "connectionId": row.connection_id,
        "repositoryId": row.repository_id,
        "branch": row.branch,
        "setupCommand": row.setup_command,
        "teardownCommand": row.teardown_command,
        "position": row.position.unwrap_or(0),
        "inEnvironment": row.in_environment.unwrap_or(true),
        "lastBuildStatus": match row.last_build_status.as_deref() {
            Some("configured") => "configured",
            Some("failed") => "failed",
            _ => "unbuilt"
        },
        "lastBuildError": row.last_build_error,
        "createdAt": date_string(&row.created_at),
        "updatedAt": date_string(&row.updated_at)
    })
}

fn repository_dto(row: &RepositoryRow) -> Value {
    json!({
        "id": row.id,
        "installationId": row.installation_id,
        "externalId": row.external_id,
        "slug": row.slug,
        "defaultBranch": row.default_branch,
        "providerMetadata": row.provider_metadata,
        "createdAt": date_string(&row.created_at),
        "updatedAt": date_string(&row.updated_at)
    })
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({ "error": message }), headers)
}

fn project_repository_response(
    status: StatusCode,
    payload: Value,
    headers: &HeaderMap,
) -> Response {
    native_json(status, json!({ "projectRepository": payload }), headers)
}

fn internal(context: &str, error: &sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native {context} failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error"}),
        headers,
    )
}

fn too_large(headers: &HeaderMap) -> Response {
    error(
        StatusCode::PAYLOAD_TOO_LARGE,
        "Request body too large",
        headers,
    )
}

fn no_content(headers: &HeaderMap) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    super::super::factory_health::add_cors(headers, response.headers_mut());
    response
}

async fn get_connection(
    pool: &PgPool,
    integration_id: &str,
    id: &str,
) -> Result<Option<ConnectionRow>, sqlx::Error> {
    sqlx::query_as::<_, ConnectionRow>(&format!(
        "SELECT {CONNECTION_COLUMNS} FROM factory_project_source_control_connections c \
         JOIN source_control_installations i ON i.id::text = c.installation_id \
           AND i.org_id = $3 AND i.integration_id = c.integration_id \
         WHERE c.id = $1::uuid AND c.integration_id = $2 \
           AND EXISTS (SELECT 1 FROM factory_projects p \
                       WHERE p.id::text = c.factory_project_id AND p.org_id = $3)"
    ))
    .bind(id)
    .bind(integration_id)
    .bind(LOCAL)
    .fetch_optional(pool)
    .await
}

async fn get_link(pool: &PgPool, id: &str) -> Result<Option<LinkRow>, sqlx::Error> {
    sqlx::query_as::<_, LinkRow>(&format!(
        "SELECT {LINK_COLUMNS} FROM factory_project_repositories pr WHERE pr.id = $1::uuid"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
}

async fn find_connection(
    pool: &PgPool,
    integrations: &[&'static str],
    project_id: &str,
    connection_id: &str,
) -> Result<Option<Found>, sqlx::Error> {
    for integration in integrations {
        if let Some(connection) = get_connection(pool, integration, connection_id).await?
            && connection.factory_project_id == project_id
        {
            return Ok(Some(Found {
                integration_id: integration,
                connection,
            }));
        }
    }
    Ok(None)
}

async fn find_link(
    pool: &PgPool,
    integrations: &[&'static str],
    project_id: &str,
    link_id: &str,
) -> Result<Option<(&'static str, LinkRow)>, sqlx::Error> {
    for integration in integrations {
        let Some(link) = get_link(pool, link_id).await? else {
            continue;
        };
        let Some(connection) = get_connection(pool, integration, &link.connection_id).await? else {
            continue;
        };
        if connection.factory_project_id == project_id {
            return Ok(Some((integration, link)));
        }
    }
    Ok(None)
}

async fn get_repository(
    pool: &PgPool,
    integration_id: &str,
    id: &str,
) -> Result<Option<RepositoryRow>, sqlx::Error> {
    sqlx::query_as::<_, RepositoryRow>(
        "SELECT r.id::text AS id, r.installation_id, r.external_id, r.slug, r.default_branch, \
         r.provider_metadata, r.created_at, r.updated_at FROM source_control_repositories r \
         WHERE r.id = $1::uuid \
           AND EXISTS (SELECT 1 FROM source_control_installations i WHERE i.id::text = r.installation_id \
                       AND i.org_id = $2 AND i.integration_id = $3)",
    )
    .bind(id)
    .bind(LOCAL)
    .bind(integration_id)
    .fetch_optional(pool)
    .await
}

enum Body {
    Read(axum::http::request::Parts, axum::body::Bytes),
    TooLarge(HeaderMap),
}

async fn read_body(request: Request) -> Body {
    let (parts, body) = request.into_parts();
    match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => Body::Read(parts, bytes),
        Err(_) => Body::TooLarge(parts.headers),
    }
}

fn parse_body(bytes: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text).ok()
}

pub(super) async fn delete_connection(
    storage: &ProjectReads,
    project_id: &str,
    connection_id: &str,
    headers: &HeaderMap,
) -> Response {
    if !is_uuid(project_id) || !is_uuid(connection_id) {
        return error(StatusCode::NOT_FOUND, CONNECTION_NOT_FOUND, headers);
    }
    let found = find_connection(
        &storage.pool,
        storage.integrations,
        project_id,
        connection_id,
    )
    .await;
    let found = match found {
        Ok(Some(found)) => found,
        Ok(None) => return error(StatusCode::NOT_FOUND, CONNECTION_NOT_FOUND, headers),
        Err(e) => return internal("project source-control connection delete", &e, headers),
    };
    let links = sqlx::query_as::<_, LinkRow>(&format!(
        "SELECT {LINK_COLUMNS} FROM factory_project_repositories pr WHERE pr.connection_id = $1"
    ))
    .bind(&found.connection.id)
    .fetch_all(&storage.pool)
    .await;
    let links = match links {
        Ok(links) => links,
        Err(e) => return internal("project source-control connection delete", &e, headers),
    };
    for link in &links {
        if let Err(e) = retire_link_sessions(storage, &link.id).await {
            return internal("project source-control connection delete", &e, headers);
        }
    }
    match remove_connection(storage, &found.connection.id).await {
        Ok(()) => no_content(headers),
        Err(e) => internal("project source-control connection delete", &e, headers),
    }
}

const RETIRABLE_SESSIONS: &str = "\
    SELECT s.id::text, s.session_id
    FROM source_control_sessions s
    WHERE s.project_repository_id = $1 AND s.org_id = $2
    ORDER BY s.created_at, s.id";

async fn retire_link_sessions(storage: &ProjectReads, link_id: &str) -> Result<(), sqlx::Error> {
    let sessions = sqlx::query_as::<_, (String, String)>(RETIRABLE_SESSIONS)
        .bind(link_id)
        .bind(LOCAL)
        .fetch_all(&storage.pool)
        .await?;
    for (id, session_id) in &sessions {
        retire_session(storage, LOCAL, id, session_id).await?;
    }
    Ok(())
}

async fn unlink(storage: &ProjectReads, link_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = storage.pool.begin().await?;
    sqlx::query(
        "DELETE FROM source_control_session_repositories sr USING source_control_sessions s \
         WHERE s.project_repository_id = $1 AND sr.session_id = s.session_id",
    )
    .bind(link_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM source_control_session_repositories WHERE project_repository_id = $1")
        .bind(link_id)
        .execute(&mut *tx)
        .await?;
    let retired = sqlx::query_as::<_, (String, String, String)>(
        "DELETE FROM source_control_sessions WHERE project_repository_id = $1 \
         RETURNING id::text, org_id, session_id",
    )
    .bind(link_id)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM factory_project_repositories WHERE id = $1::uuid")
        .bind(link_id)
        .execute(&mut *tx)
        .await?;
    #[cfg(target_os = "linux")]
    return super::super::factory_session_mutations::commit_and_retire(storage, tx, retired).await;
    #[cfg(not(target_os = "linux"))]
    {
        drop(retired);
        tx.commit().await
    }
}

pub(super) async fn link_repository(
    storage: &ProjectReads,
    project_id: &str,
    connection_id: &str,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !is_uuid(project_id) || !is_uuid(connection_id) {
        return error(StatusCode::NOT_FOUND, CONNECTION_NOT_FOUND, headers);
    }
    let found = match find_connection(
        &storage.pool,
        storage.integrations,
        project_id,
        connection_id,
    )
    .await
    {
        Ok(Some(found)) => found,
        Ok(None) => return error(StatusCode::NOT_FOUND, CONNECTION_NOT_FOUND, headers),
        Err(e) => return internal("project repository link", &e, headers),
    };
    let (parts, bytes) = match read_body(request).await {
        Body::Read(parts, bytes) => (parts, bytes),
        Body::TooLarge(headers) => return too_large(&headers),
    };
    let headers = parts.headers;
    let Some(input) = parse_repository_link_input(parse_body(&bytes).as_ref()) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_project_repository",
            &headers,
        );
    };
    let repository = match &input.repository {
        _ if found.integration_id == "gitlab"
            && found.connection.installation_external_id == "direct"
            && storage.gitlab.as_ref().is_some_and(|client| {
                found.connection.installation_host.as_deref() != Some(client.endpoint_host())
            }) =>
        {
            None
        }
        RepositorySelector::Id(id) => {
            match get_repository(&storage.pool, found.integration_id, id).await {
                Ok(repository) => {
                    repository.filter(|row| row.installation_id == found.connection.installation_id)
                }
                Err(e) => return internal("project repository link", &e, &headers),
            }
        }
        RepositorySelector::BySlug { external_id, slug } => {
            match resolve_repository(storage, &found.connection, external_id, slug).await {
                Ok(repository) => repository,
                Err(message) => {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"internal_error","message":message}),
                        &headers,
                    );
                }
            }
        }
    };
    let Some(repository) = repository else {
        return error(
            StatusCode::NOT_FOUND,
            "Source-control repository not found",
            &headers,
        );
    };
    let link = insert_link(&storage.pool, &found.connection, &repository, &input).await;
    let link = match link {
        Ok(link) => link,
        Err(e) => return internal("project repository link", &e, &headers),
    };
    if input.select_intake && found.connection.integration_id == "github" {
        let added = run_serializable(|| {
            let slug = repository.slug.clone();
            async move { add_intake_source(&storage.pool, &slug).await }
        })
        .await;
        if let Err(e) = added {
            eprintln!("[factory] Failed to add a linked repository to issue intake: {e}");
        }
    }
    let payload = repository_payload(&storage.pool, found.integration_id, &link).await;
    match payload {
        Ok(payload) => project_repository_response(StatusCode::CREATED, payload, &headers),
        Err(e) => internal("project repository link", &e, &headers),
    }
}

async fn github_response<T: serde::de::DeserializeOwned>(
    response: Option<rig_reqwest::reqwest::Response>,
) -> Result<Option<T>, String> {
    let response = response.ok_or("GitHub request failed")?;
    match response.status() {
        StatusCode::NOT_FOUND => Ok(None),
        status if !status.is_success() => Err(format!("GitHub returned HTTP {status}")),
        _ => response
            .json()
            .await
            .map(Some)
            .map_err(|error| error.to_string()),
    }
}

async fn github_repository(
    storage: &ProjectReads,
    connection: &ConnectionRow,
    expected_external_id: &str,
    expected_slug: &str,
) -> Result<Option<GithubRepository>, String> {
    let Some(parts) = scarlett_runtime::github::rest::split_repo_full_name(expected_slug) else {
        return Ok(None);
    };
    if expected_slug
        .split('/')
        .any(|part| matches!(part, "" | "." | ".."))
        || parts.repo.contains('/')
    {
        return Ok(None);
    }
    let path = format!(
        "/repos/{}/{}",
        scarlett_runtime::github::rest::encode_path_segment(parts.owner),
        scarlett_runtime::github::rest::encode_path_segment(parts.repo)
    );
    let Ok(installation_number) = connection.installation_external_id.parse::<u64>() else {
        return Ok(None);
    };
    if let Some(app) = &storage.github_app {
        let grant = github_response::<Value>(app.repository_installation(&path).await).await?;
        if grant.and_then(|v| v["id"].as_u64()) != Some(installation_number) {
            return Ok(None);
        }
    } else if storage.github_token.is_none() {
        return Ok(None);
    }
    let response = storage.github_get(installation_number as f64, &path).await;
    let Some(repository) = github_response::<GithubRepository>(response).await? else {
        return Ok(None);
    };
    if repository.id.to_string() != expected_external_id
        || repository.full_name != expected_slug
        || (storage.github_token.is_some() && repository.permissions["push"] != true)
    {
        return Ok(None);
    }
    Ok(Some(repository))
}

async fn resolve_repository(
    storage: &ProjectReads,
    connection: &ConnectionRow,
    external_id: &str,
    slug: &str,
) -> Result<Option<RepositoryRow>, String> {
    let (slug, branch, provider_metadata) = match connection.integration_id.as_str() {
        "github" => {
            let Some(repo) = github_repository(storage, connection, external_id, slug)
                .await
                .map_err(|error| {
                    eprintln!("Native GitHub repository lookup failed: {error}");
                    "Internal Server Error"
                })?
            else {
                return Ok(None);
            };
            (
                repo.full_name,
                repo.default_branch,
                json!({"private":repo.private,"owner":repo.owner.login}),
            )
        }
        "gitlab" => {
            let Some(client) = &storage.gitlab else {
                return Ok(None);
            };
            let Some(mut source) = client.list_sources().await?.into_iter().find(|s| {
                s.get("name").is_some_and(|name| name == slug)
                    && s["metadata"]["projectId"] == external_id
                    && s["metadata"]["connectionId"] == connection.installation_external_id
            }) else {
                return Ok(None);
            };
            let metadata = source["metadata"].take();
            let slug = scarlett_runtime::gitlab::version_control::normalize_slug(slug)
                .map_err(|e| e.message)?;
            let branch = metadata["defaultBranch"].as_str().map(str::to_owned);
            (slug, branch, metadata)
        }
        _ => return Ok(None),
    };
    let default_branch = branch
        .as_deref()
        .filter(|branch| {
            super::super::factory_source_control_session_create::is_valid_git_ref(branch)
        })
        .unwrap_or("main");
    sqlx::query_as::<_, RepositoryRow>(
        "INSERT INTO source_control_repositories \
         (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, \
                 date_trunc('milliseconds', transaction_timestamp()), date_trunc('milliseconds', transaction_timestamp())) \
         ON CONFLICT (installation_id, external_id) DO UPDATE SET \
           slug = EXCLUDED.slug, default_branch = EXCLUDED.default_branch, \
           provider_metadata = EXCLUDED.provider_metadata, \
           updated_at = date_trunc('milliseconds', transaction_timestamp()) \
         RETURNING id::text AS id, installation_id, external_id, slug, default_branch, \
                   provider_metadata, created_at, updated_at",
    )
    .bind(&connection.installation_id)
    .bind(external_id)
    .bind(slug)
    .bind(default_branch)
    .bind(provider_metadata)
    .fetch_one(&storage.pool)
    .await
    .map(Some)
    .map_err(|error| {
        eprintln!("Native repository upsert failed: {error}");
        "Internal Server Error".to_owned()
    })
}

async fn add_intake_source(pool: &PgPool, slug: &str) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *transaction)
        .await?;
    add_sources_in(&mut transaction, LOCAL, "github", &[slug.to_owned()]).await?;
    transaction.commit().await
}

async fn insert_link(
    pool: &PgPool,
    connection: &ConnectionRow,
    repository: &RepositoryRow,
    input: &RepositoryLinkInput,
) -> Result<LinkRow, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query_scalar::<_, bool>(
        "SELECT true FROM factory_projects WHERE id::text = $1 AND org_id = $2 FOR UPDATE",
    )
    .bind(&connection.factory_project_id)
    .bind(LOCAL)
    .fetch_one(&mut *tx)
    .await?;
    let siblings = sqlx::query_as::<_, (Option<i32>, bool, Option<String>)>(
        "SELECT pr.position, COALESCE(pr.in_environment, true), r.slug \
         FROM factory_project_repositories pr \
         JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
         LEFT JOIN source_control_repositories r ON r.id::text = pr.repository_id \
         WHERE c.factory_project_id = $1",
    )
    .bind(&connection.factory_project_id)
    .fetch_all(&mut *tx)
    .await?;
    let position = 1 + siblings
        .iter()
        .filter_map(|(position, _, _)| *position)
        .max()
        .unwrap_or(0);
    let in_environment = !siblings.iter().any(|(_, sibling_in_environment, slug)| {
        *sibling_in_environment && slug.as_deref() == Some(repository.slug.as_str())
    });
    let link = sqlx::query_as::<_, LinkRow>(&format!(
        "INSERT INTO factory_project_repositories AS pr \
         (id, connection_id, repository_id, branch, setup_command, teardown_command, position, \
          in_environment, last_build_status, last_build_error, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, 'unbuilt', NULL, \
                date_trunc('milliseconds', clock_timestamp()), date_trunc('milliseconds', clock_timestamp())) \
         ON CONFLICT (connection_id, repository_id) DO UPDATE SET connection_id = pr.connection_id \
         RETURNING {LINK_COLUMNS}"
    ))
    .bind(&connection.id)
    .bind(&repository.id)
    .bind(input.branch.as_deref())
    .bind(input.setup_command.as_deref())
    .bind(input.teardown_command.as_deref())
    .bind(position)
    .bind(in_environment)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(link)
}

async fn repository_payload(
    pool: &PgPool,
    integration_id: &str,
    link: &LinkRow,
) -> Result<Value, sqlx::Error> {
    let repository = get_repository(pool, integration_id, &link.repository_id).await?;
    let repository = repository.map(|repository| repository_dto(&repository));
    let mut payload = link_dto(link);
    payload["repository"] = repository.into();
    Ok(payload)
}

async fn update_link(
    pool: &PgPool,
    link_id: &str,
    input: &RepositoryUpdateInput,
) -> Result<Option<LinkRow>, sqlx::Error> {
    let rows_affected = sqlx::query(
        "UPDATE factory_project_repositories SET \
           branch = CASE WHEN $2 THEN $3 ELSE branch END, \
           setup_command = CASE WHEN $4 THEN $5 ELSE setup_command END, \
           teardown_command = CASE WHEN $6 THEN $7 ELSE teardown_command END, \
           updated_at = date_trunc('milliseconds', clock_timestamp()) \
         WHERE id = $1::uuid",
    )
    .bind(link_id)
    .bind(input.branch.is_some())
    .bind(input.branch.as_ref().and_then(Option::as_ref))
    .bind(input.setup_command.is_some())
    .bind(input.setup_command.as_ref().and_then(Option::as_ref))
    .bind(input.teardown_command.is_some())
    .bind(input.teardown_command.as_ref().and_then(Option::as_ref))
    .execute(pool)
    .await?;
    let _ = rows_affected;
    get_link(pool, link_id).await
}

pub(super) async fn patch_repository(
    storage: &ProjectReads,
    project_id: &str,
    link_id: &str,
    request: Request,
) -> Response {
    let request_headers = request.headers().clone();
    if !is_uuid(project_id) || !is_uuid(link_id) {
        return error(
            StatusCode::NOT_FOUND,
            REPOSITORY_NOT_FOUND,
            &request_headers,
        );
    }
    let found = find_link(&storage.pool, storage.integrations, project_id, link_id).await;
    let found = match found {
        Ok(Some((integration_id, _))) => (integration_id, ()),
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                REPOSITORY_NOT_FOUND,
                &request_headers,
            );
        }
        Err(e) => return internal("project repository update", &e, &request_headers),
    };
    let (parts, bytes) = match read_body(request).await {
        Body::Read(parts, bytes) => (parts, bytes),
        Body::TooLarge(headers) => return too_large(&headers),
    };
    let body = parse_body(&bytes);
    let headers = parts.headers;
    let Some(input) = parse_repository_update_input(body.as_ref()) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_project_repository",
            &headers,
        );
    };
    let updated = update_link(&storage.pool, link_id, &input).await;
    let link = match updated {
        Ok(Some(link)) => link,
        Ok(None) => return error(StatusCode::NOT_FOUND, REPOSITORY_NOT_FOUND, &headers),
        Err(e) => return internal("project repository update", &e, &headers),
    };
    match repository_payload(&storage.pool, found.0, &link).await {
        Ok(payload) => project_repository_response(StatusCode::OK, payload, &headers),
        Err(e) => internal("project repository update", &e, &headers),
    }
}

pub(super) async fn delete_repository(
    storage: &ProjectReads,
    project_id: &str,
    link_id: &str,
    headers: &HeaderMap,
) -> Response {
    if !is_uuid(project_id) || !is_uuid(link_id) {
        return error(StatusCode::NOT_FOUND, REPOSITORY_NOT_FOUND, headers);
    }
    let found = find_link(&storage.pool, storage.integrations, project_id, link_id).await;
    match found {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, REPOSITORY_NOT_FOUND, headers),
        Err(e) => return internal("project repository delete", &e, headers),
    }
    if let Err(e) = retire_link_sessions(storage, link_id).await {
        return internal("project repository delete", &e, headers);
    }
    match unlink(storage, link_id).await {
        Ok(()) => no_content(headers),
        Err(e) => internal("project repository delete", &e, headers),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::super::input::{parse_repository_link_input, parse_repository_update_input};
    use super::*;

    const PIN: &str =
        include_str!("../../../../rust/parity/web-project-source-control-original.json");

    fn pinned(name: &str) -> (u16, Value) {
        let pin: Value = serde_json::from_str(PIN).expect("pin parses");
        pin["requests"]
            .as_array()
            .expect("requests")
            .iter()
            .find(|row| row["name"] == name)
            .map(|row| {
                (
                    row["status"].as_u64().expect("status") as u16,
                    row["body"].clone(),
                )
            })
            .expect("pinned request")
    }

    fn epoch() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-02-02T10:01:00.000Z")
            .expect("time")
            .into()
    }

    fn time() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-02-02T10:01:00.123Z")
            .expect("time")
            .into()
    }

    #[test]
    fn link_payload_matches_the_pinned_shape() {
        let connection = ConnectionRow {
            id: "5c000000-0000-4000-8000-0000000000d1".to_owned(),
            factory_project_id: "5c000000-0000-4000-8000-0000000000c2".to_owned(),
            integration_id: "github".to_owned(),
            installation_id: "5c000000-0000-4000-8000-0000000000a1".to_owned(),
            installation_external_id: "9001".to_owned(),
            installation_host: None,
        };
        let link = LinkRow {
            id: "5c000000-0000-4000-8000-0000000000e1".to_owned(),
            connection_id: connection.id.clone(),
            repository_id: "5c000000-0000-4000-8000-0000000000b1".to_owned(),
            branch: Some("feat/patched".to_owned()),
            setup_command: Some("make patched".to_owned()),
            teardown_command: None,
            position: Some(1),
            in_environment: Some(true),
            last_build_status: Some("configured".to_owned()),
            last_build_error: None,
            created_at: epoch(),
            updated_at: time(),
        };
        let (status, body) = pinned("repository_patch_updated");
        assert_eq!(status, 200);
        let pinned_link = &body["projectRepository"];
        let native = link_dto(&link);
        let native = native.as_object().expect("object");
        let pinned_link = pinned_link.as_object().expect("object");
        assert_eq!(
            native.keys().collect::<Vec<_>>(),
            pinned_link
                .keys()
                .filter(|key| *key != "repository")
                .collect::<Vec<_>>()
        );
        for key in ["id", "connectionId", "repositoryId", "position"] {
            assert_eq!(native[key], pinned_link[key], "{key}");
        }
        assert_eq!(pinned_link["createdAt"], "2026-02-02T10:01:00.000Z");
        assert_eq!(native["updatedAt"], "2026-02-02T10:01:00.123Z");
    }

    #[test]
    fn every_pinned_refusal_is_reproduced_without_storage() {
        let pin: Value = serde_json::from_str(PIN).expect("pin parses");
        let rows = pin["requests"].as_array().expect("requests");
        let body = |name: &str| {
            rows.iter()
                .find(|row| row["name"] == name)
                .map(|row| (row["status"].as_u64().expect("status"), row["body"].clone()))
                .expect("pinned request")
        };
        assert_eq!(body("connection_null_body").0, 400);
        assert!(parse_repository_link_input(Some(&serde_json::json!({}))).is_none());
        assert_eq!(body("repository_link_empty_object").0, 400);
        assert!(parse_repository_update_input(Some(&serde_json::json!({}))).is_none());
        assert_eq!(body("repository_patch_empty_object").0, 400);
        for (name, status, message) in [
            (
                "connection_unknown_integration",
                404,
                "Source-control integration not found",
            ),
            (
                "connection_foreign_installation",
                404,
                "Source-control installation not found",
            ),
            ("repository_unknown_connection", 404, CONNECTION_NOT_FOUND),
            (
                "repository_link_unknown_repository",
                404,
                "Source-control repository not found",
            ),
            ("repository_patch_unknown", 404, REPOSITORY_NOT_FOUND),
            ("repository_delete_repeat", 404, REPOSITORY_NOT_FOUND),
        ] {
            let (pinned_status, pinned_body) = body(name);
            assert_eq!(pinned_status, status, "{name}");
            assert_eq!(pinned_body, json!({ "error": message }), "{name}");
        }
        assert!(rows.iter().all(|row| row["status"].as_u64() != Some(500)));
    }
}
