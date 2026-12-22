use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use reqwest::Client;
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::factory_catalog_custom_reads::url_problem;
use super::super::factory_catalog_routes::{CustomProviders, custom_providers_unavailable};
use super::check_client::{self, Failure};
use super::draft::{self, CheckRequest, ConnectionDraft, Draft, InputError, Refusal, Resolved};
use super::hosted_on_platform;
use super::persist::{self, SaveError, SecretError, VerifiedSave};
use super::{BODY_LIMIT, ProjectReads, ProviderRow, SecretKey, native_json, save_error};
use crate::factory_spa::percent_decode;

pub(super) enum CheckError {
    Input(InputError),
    UrlRefused(&'static str),
    Save(SaveError),
    Failed(Failure),
}

impl From<SaveError> for CheckError {
    fn from(error: SaveError) -> Self {
        Self::Save(error)
    }
}

impl From<Refusal> for CheckError {
    fn from(refusal: Refusal) -> Self {
        Self::Save(refusal.into())
    }
}

impl CheckError {
    pub(super) fn response(self, headers: &HeaderMap) -> Response {
        match self {
            Self::Input(error) => native_json(StatusCode::BAD_REQUEST, error.body(), headers),
            Self::Save(error) => save_error(error, headers),
            Self::UrlRefused(message) => native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "custom_endpoint_url_refused", "message": message}),
                headers,
            ),
            Self::Failed(failure) => native_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({
                    "error": "custom_endpoint_check_failed",
                    "message": "The connection test failed, so the provider was not saved.",
                    "failure": failure,
                }),
                headers,
            ),
        }
    }
}

fn is_check_path(path: &str) -> bool {
    let mut segments = path.split('/');
    ["", "web", "config", "custom-providers", "check"]
        .iter()
        .all(|expected| {
            segments
                .next()
                .and_then(percent_decode)
                .is_some_and(|segment| segment == *expected)
        })
        && segments.next().is_none()
}

pub(in super::super) async fn check(
    Extension(storage): Extension<ProjectReads>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if !is_check_path(request.uri().path()) {
        return super::super::factory_request_gate::not_found(&request);
    }
    if !super::super::factory_request_gate::local_request(&request) {
        return super::unauthorized(&request);
    }
    if !domain.initialize_model_catalog().await {
        return custom_providers_unavailable(request.headers());
    }
    let key = &storage.sandbox_env_key;
    let client = &storage.provider_check_client;
    let (parts, body) = request.into_parts();
    let reply = |status, body| native_json(status, body, &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
        );
    };
    let Ok(value) = serde_json::from_slice(&bytes) else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid JSON body"}),
        );
    };
    let parsed = match draft::parse_check(&value) {
        Ok(parsed) => parsed,
        Err(error) => return CheckError::Input(error).response(&parts.headers),
    };
    match run_check(client, &storage.pool, key, parsed).await {
        Ok(body) => reply(StatusCode::OK, body),
        Err(error) => error.response(&parts.headers),
    }
}

async fn run_check(
    client: &Client,
    pool: &PgPool,
    key: &SecretKey,
    parsed: CheckRequest<'_>,
) -> Result<Value, CheckError> {
    let row = requested_row(pool, parsed.personal, parsed.previous_id).await?;
    let checking_stored = parsed.connection.is_none();
    let connection = match parsed.connection {
        Some(connection) => connection,
        None => ConnectionDraft::stored(&row.as_ref().ok_or(Refusal::NotFound)?.url)
            .map_err(CheckError::Input)?,
    };
    if let Some(problem) = url_problem(connection.url, hosted_on_platform()) {
        return Err(CheckError::UrlRefused(problem));
    }
    let decoded = decode(row.as_ref(), key)?;
    let saved = decoded
        .as_ref()
        .zip(row.as_ref())
        .map(|(decoded, row)| decoded.saved(row));
    let resolved = connection.resolve(saved.as_ref())?;
    let (models, reply) = tokio::join!(
        check_client::list(client, connection.url, &resolved),
        test_model(client, connection.url, &resolved, parsed.model),
    );
    let updated = match (checking_stored, row.as_ref()) {
        (true, Some(row)) => persist::record_check(pool, row, models.failure_message()).await?,
        _ => None,
    };
    let mut body = json!({"ok": true, "check": {"models": models}});
    if let Some(reply) = reply {
        body["check"]["reply"] = json!(reply);
    }
    if let Some(row) = updated {
        body["provider"] = row.settings(key).map_err(secret_error)?;
    }
    Ok(body)
}

async fn test_model(
    client: &Client,
    url: &str,
    resolved: &Resolved<'_>,
    model: Option<&str>,
) -> Option<check_client::Outcome<check_client::Reply>> {
    Some(check_client::complete(client, url, resolved, model?).await)
}

pub(super) async fn verify_save(
    client: &Client,
    pool: &PgPool,
    key: &SecretKey,
    draft: &Draft<'_>,
) -> Result<VerifiedSave, CheckError> {
    if draft.previous_id != Some(draft.id.as_str())
        && persist::lookup(pool, draft.personal, &draft.id)
            .await?
            .is_some()
    {
        return Err(Refusal::NameTaken.into());
    }
    let snapshot = requested_row(pool, draft.personal, draft.previous_id).await?;
    let decoded = decode(snapshot.as_ref(), key)?;
    let saved = decoded
        .as_ref()
        .zip(snapshot.as_ref())
        .map(|(decoded, row)| decoded.saved(row));
    let resolved = draft.connection.resolve(saved.as_ref())?;
    check_client::list(client, draft.connection.url, &resolved)
        .await
        .into_result()
        .map_err(CheckError::Failed)?;
    Ok(VerifiedSave {
        snapshot,
        last_check: persist::last_check(None),
    })
}

async fn requested_row(
    pool: &PgPool,
    personal: bool,
    id: Option<&str>,
) -> Result<Option<ProviderRow>, SaveError> {
    let Some(id) = id else { return Ok(None) };
    persist::lookup(pool, personal, id)
        .await?
        .map(Some)
        .ok_or_else(|| Refusal::NotFound.into())
}

fn decode<'a>(
    row: Option<&'a ProviderRow>,
    key: &SecretKey,
) -> Result<Option<super::Decoded<'a>>, CheckError> {
    row.map(|row| row.decode(key))
        .transpose()
        .map_err(secret_error)
}

fn secret_error(error: super::DecryptError) -> CheckError {
    SaveError::Secret(SecretError::from(error)).into()
}
