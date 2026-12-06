//! Loopback skill mutations for the Native Factory lab profile.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_attention_receipts::project_exists;
use super::factory_audit_write;
use super::factory_projects::is_uuid;
use super::factory_skill_originals::{OriginalRecord, discover_named_original, resolve_local_root};
use super::factory_skill_overrides_read::{
    UnsupportedFrontmatter, content_hash, skill_entry, stamp,
};
use super::factory_skill_overrides_write::{self as storage, Scope, Write};
use super::factory_skill_write_validation::{self as validation, ValidationError};
use super::factory_skill_yaml::decode;
use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
type Reply = (StatusCode, Value);

#[derive(Deserialize)]
pub(super) struct NamedPath {
    id: String,
    name: String,
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Disk(#[from] std::io::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Frontmatter(#[from] UnsupportedFrontmatter),
}

pub(super) async fn collection(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !native_request(&original, &request) {
        return original::proxy(State(original), request).await;
    }
    // skills.js:266-267 maps an invalid creation path to this 404.
    let Ok(Path(project)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let result = create(&storage.pool, &project, body, &parts.headers).await;
    finish(result, &parts.headers)
}

pub(super) async fn named(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<NamedPath>, PathRejection>,
    request: Request,
) -> Response {
    if !matches!(*request.method(), Method::PUT | Method::DELETE)
        || !native_request(&original, &request)
    {
        return original::proxy(State(original), request).await;
    }
    // skills.js:178-185 maps invalid override paths to this 404.
    let Ok(Path(path)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"not_found", "message":"Skill not found."}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let save = (parts.method == Method::PUT).then_some(body);
    let result = edit(&storage.pool, &path, save, &parts.headers).await;
    finish(result, &parts.headers)
}

fn native_request(original: &Original, request: &Request) -> bool {
    matches!(original, Original::Disabled) && local_mutation_request(request)
}

async fn create(
    pool: &PgPool,
    project: &str,
    body: Body,
    headers: &HeaderMap,
) -> Result<Reply, Error> {
    if !is_uuid(project) || !has_project(pool, project).await? {
        return Ok(missing_project());
    }
    let input = match read_body(body).await {
        Ok(input) => input,
        Err(reply) => return Ok(reply),
    };
    let (name, content) = match validation::create(&input) {
        Ok(payload) => payload,
        Err(error) => return from_validation(error),
    };
    let exists = || {
        (
            StatusCode::CONFLICT,
            json!({"error":"skill_exists", "message":format!("A skill named \"{name}\" already exists. Edit it instead.")}),
        )
    };
    if find_original(name).await?.is_some() {
        return Ok(exists());
    }
    let mut entry = skill_entry(name, content, None, &decode)?;
    let scope = scope(project, name);
    let Some(updated) = storage::write(pool, scope, content, Write::Create).await? else {
        return Ok(exists());
    };
    entry.insert("created".to_owned(), stamp(scope.actor, updated));
    audit(pool, scope, "factory.skill.created", json!({}), headers).await;
    Ok((StatusCode::CREATED, json!({"skill":entry})))
}

async fn edit(
    pool: &PgPool,
    path: &NamedPath,
    save: Option<Body>,
    headers: &HeaderMap,
) -> Result<Reply, Error> {
    if !is_uuid(&path.id) || !validation::valid_name(&path.name) {
        return Ok(missing_skill("Skill not found."));
    }
    if !has_project(pool, &path.id).await? {
        return Ok(missing_project());
    }
    let scope = scope(&path.id, &path.name);
    let original = find_original(scope.name).await?;
    let original = original.as_ref().map(OriginalRecord::as_original);
    let missing = || missing_skill(&format!("Skill \"{}\" not found.", scope.name));
    if original.is_none() && !storage::is_created(pool, scope).await? {
        return Ok(missing());
    }
    let Some(body) = save else {
        let skill = original
            .map(|entry| skill_entry(scope.name, entry.raw, Some(entry.origin), &decode))
            .transpose()?;
        if storage::delete(pool, scope).await? {
            let action = if original.is_some() {
                "factory.skill.reverted"
            } else {
                "factory.skill.deleted"
            };
            audit(pool, scope, action, json!({}), headers).await;
        }
        return Ok((StatusCode::OK, json!({"skill":skill})));
    };
    let input = match read_body(body).await {
        Ok(input) => input,
        Err(reply) => return Ok(reply),
    };
    let content = match validation::save(&input, scope.name) {
        Ok(content) => content,
        Err(error) => return from_validation(error),
    };
    let mut entry = skill_entry(
        scope.name,
        content,
        original.map(|item| item.origin),
        &decode,
    )?;
    let base_hash = original.map(|item| content_hash(item.raw));
    let command = base_hash
        .as_deref()
        .map_or(Write::UpdateCreated, |base_hash| Write::Edit { base_hash });
    let Some(updated) = storage::write(pool, scope, content, command).await? else {
        return Ok(missing());
    };
    let origin = if let Some(original) = original {
        entry.insert("edited".to_owned(), stamp(scope.actor, updated));
        entry.insert("originalChanged".to_owned(), Value::Bool(false));
        original.origin.as_str()
    } else {
        entry.insert("created".to_owned(), stamp(scope.actor, updated));
        "project"
    };
    audit(
        pool,
        scope,
        "factory.skill.updated",
        json!({"origin":origin}),
        headers,
    )
    .await;
    Ok((StatusCode::OK, json!({"skill":entry})))
}

async fn has_project(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    project_exists(&mut conn, LOCAL, project).await
}

fn scope<'a>(project: &'a str, name: &'a str) -> Scope<'a> {
    Scope {
        org: LOCAL,
        project,
        name,
        actor: LOCAL,
    }
}

async fn find_original(name: &str) -> Result<Option<OriginalRecord>, Error> {
    let name = name.to_owned();
    Ok(tokio::task::spawn_blocking(move || {
        let cwd = std::env::current_dir()?;
        let root = resolve_local_root(&cwd);
        discover_named_original(root.as_deref(), name)
    })
    .await??)
}

async fn read_body(body: Body) -> Result<Value, Reply> {
    let bytes = to_bytes(body, BODY_LIMIT).await.map_err(|_| {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
        )
    })?;
    let utf8 = String::from_utf8_lossy(&bytes);
    serde_json::from_str(utf8.strip_prefix('\u{feff}').unwrap_or(&utf8)).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_request", "message":"Invalid JSON body."}),
        )
    })
}

async fn audit(
    pool: &PgPool,
    scope: Scope<'_>,
    action: &str,
    metadata: Value,
    headers: &HeaderMap,
) {
    let event = factory_audit_write::Event {
        org: scope.org,
        actor: scope.actor,
        project: scope.project,
        action,
        targets: json!([{"type":"skill", "id":scope.name}]),
        metadata,
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native skill mutation audit failed: {error}");
    }
}

fn from_validation(error: ValidationError) -> Result<Reply, Error> {
    match error {
        ValidationError::Invalid(message) => Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_skill", "message":message}),
        )),
        ValidationError::Unsupported(error) => Err(Error::Frontmatter(error)),
    }
}

fn missing_project() -> Reply {
    (StatusCode::NOT_FOUND, json!({"error":"Project not found"}))
}

fn missing_skill(message: &str) -> Reply {
    (
        StatusCode::NOT_FOUND,
        json!({"error":"not_found", "message":message}),
    )
}

fn finish(result: Result<Reply, Error>, headers: &HeaderMap) -> Response {
    let (status, body) = match result {
        Ok(reply) => reply,
        Err(Error::Frontmatter(_)) => (
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"native_route_unavailable"}),
        ),
        Err(error) => {
            // A native write must not be retried after an ambiguous commit.
            eprintln!("Native skill mutation failed: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
            )
        }
    };
    native_json(status, body, headers)
}
