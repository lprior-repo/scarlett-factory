use std::future::Future;

use axum::body::{Body, Bytes};
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use http_body_util::{BodyExt, Limited};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use uuid::Uuid;

mod store;

use crate::units::parity::{ApiError, ApiPrincipal, ProjectScope, RequestId};
use store::{
    BLOB_MAX, LogRecord, OpenAccess, RecordLeaseStore, StoreError, now_ms, valid_hash, valid_log,
    wire_log_record, wire_platform_record,
};

const RECORD_BATCH_BODY_LIMIT: usize = 256 * 1024 * 1024;

pub(crate) const OPERATIONS: &[crate::units::parity::Operation] = &[
    operation(
        "openPetriRun",
        "POST",
        "/api/v1/runs/{id}/petri/open",
        4_718_592,
    ),
    operation(
        "releasePetriRun",
        "POST",
        "/api/v1/runs/{id}/petri/release",
        4_718_592,
    ),
    operation(
        "listPetriRecords",
        "GET",
        "/api/v1/runs/{id}/petri/logs/{log}/records",
        4_718_592,
    ),
    operation(
        "appendPetriRecords",
        "POST",
        "/api/v1/runs/{id}/petri/logs/{log}/records",
        268_435_456,
    ),
    operation(
        "writePetriBlob",
        "POST",
        "/api/v1/runs/{id}/petri/blobs",
        4_718_592,
    ),
    operation(
        "readPetriBlob",
        "GET",
        "/api/v1/runs/{id}/petri/blobs/{blobHash}",
        4_718_592,
    ),
    operation(
        "listPetriPlatformRecords",
        "GET",
        "/api/v1/runs/{id}/petri/platform-records",
        4_718_592,
    ),
    operation(
        "appendPetriPlatformRecord",
        "POST",
        "/api/v1/runs/{id}/petri/platform-records",
        268_435_456,
    ),
];

const fn operation(
    name: &'static str,
    method: &'static str,
    path: &'static str,
    body_limit: usize,
) -> crate::units::parity::Operation {
    crate::units::parity::Operation {
        family: crate::units::parity::Family::Fabro,
        operation: name,
        method,
        path,
        slice: "FB17",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Access {
    Create,
    Write,
    Read,
}

#[derive(Deserialize)]
struct OpenRequest {
    access: Access,
    owner: Option<String>,
}

#[derive(Deserialize)]
struct ReleaseRequest {
    owner: String,
}

#[derive(Deserialize)]
struct OwnerQuery {
    owner: String,
}

#[derive(Deserialize)]
struct KindQuery {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct RecordWire {
    seq: u64,
    recorded_at: u64,
    record: Map<String, Value>,
}

#[derive(Deserialize)]
struct AppendRequest {
    owner: String,
    records: Vec<RecordWire>,
}

#[derive(Deserialize)]
struct PlatformAppendRequest {
    record: Map<String, Value>,
    execution: Option<u64>,
    firing: Option<u64>,
}

pub(crate) fn router<S>(pool: PgPool) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new().nest(
        "/api/v1",
        Router::new()
            .route(
                "/runs/{id}/petri/open",
                post(open_run).layer(DefaultBodyLimit::max(BLOB_MAX)),
            )
            .route(
                "/runs/{id}/petri/release",
                post(release_run).layer(DefaultBodyLimit::max(BLOB_MAX)),
            )
            .route(
                "/runs/{id}/petri/logs/{log}/records",
                get(list_records)
                    .post(append_records.layer(DefaultBodyLimit::max(RECORD_BATCH_BODY_LIMIT))),
            )
            .route(
                "/runs/{id}/petri/blobs",
                post(write_blob).layer(DefaultBodyLimit::max(BLOB_MAX)),
            )
            .route("/runs/{id}/petri/blobs/{blobHash}", get(read_blob))
            .route(
                "/runs/{id}/petri/platform-records",
                get(list_platform_records).post(
                    append_platform_record.layer(DefaultBodyLimit::max(RECORD_BATCH_BODY_LIMIT)),
                ),
            )
            .with_state(RecordLeaseStore::new(pool)),
    )
}

async fn open_run(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path(run_id): Path<Uuid>,
    request_id: Option<Extension<RequestId>>,
    payload: Result<Json<OpenRequest>, JsonRejection>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        let Json(request) = payload.map_err(json_error)?;
        let access = match (request.access, request.owner) {
            (Access::Create, Some(owner)) => OpenAccess::Create(checked_owner(&owner)?),
            (Access::Write, Some(owner)) => OpenAccess::Write(checked_owner(&owner)?),
            (Access::Read, _) => OpenAccess::Read,
            (Access::Create | Access::Write, None) => {
                return Err(ApiError::bad_request(
                    "`owner` is required to open run records for writing.",
                ));
            }
        };
        let locator = store
            .open(&scope, run_id, access, now_ms())
            .await
            .map_err(store_error)?;
        Ok(Json(json!({ "locator": locator })).into_response())
    })
    .await
}

async fn release_run(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path(run_id): Path<Uuid>,
    request_id: Option<Extension<RequestId>>,
    payload: Result<Json<ReleaseRequest>, JsonRejection>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        let Json(request) = payload.map_err(json_error)?;
        store
            .release(&scope, run_id, checked_owner(&request.owner)?)
            .await
            .map_err(store_error)?;
        Ok(StatusCode::NO_CONTENT.into_response())
    })
    .await
}

async fn list_records(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path((run_id, log)): Path<(Uuid, String)>,
    request_id: Option<Extension<RequestId>>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        check_log(&log)?;
        let records = store
            .list_records(&scope, run_id, &log)
            .await
            .map_err(store_error)?;
        let records = records
            .iter()
            .map(wire_log_record)
            .collect::<Result<Vec<_>, _>>()
            .map_err(store_error)?;
        Ok(Json(json!({ "records": records })).into_response())
    })
    .await
}

async fn append_records(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path((run_id, log)): Path<(Uuid, String)>,
    request_id: Option<Extension<RequestId>>,
    payload: Result<Json<AppendRequest>, JsonRejection>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        check_log(&log)?;
        let Json(request) = payload.map_err(json_error)?;
        let records = request
            .records
            .into_iter()
            .map(stored_record)
            .collect::<Result<Vec<_>, _>>()?;
        store
            .append_records(
                &scope,
                run_id,
                checked_owner(&request.owner)?,
                &log,
                &records,
            )
            .await
            .map_err(store_error)?;
        Ok(StatusCode::NO_CONTENT.into_response())
    })
    .await
}

async fn write_blob(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path(run_id): Path<Uuid>,
    request_id: Option<Extension<RequestId>>,
    query: Result<Query<OwnerQuery>, QueryRejection>,
    body: Body,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        let Query(query) = query.map_err(query_error)?;
        let bytes = match Limited::new(body, BLOB_MAX).collect().await {
            Ok(collected) => collected.to_bytes(),
            Err(error) if error.is::<http_body_util::LengthLimitError>() => {
                return Err(ApiError::with_code(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "The run record blob is too large.",
                    "petri_blob_too_large",
                ));
            }
            Err(_) => return Err(ApiError::bad_request("The request body could not be read.")),
        };
        let hash = store
            .write_blob(
                &scope,
                run_id,
                checked_owner(&query.owner)?,
                &bytes,
                now_ms(),
            )
            .await
            .map_err(store_error)?;
        Ok(Json(json!({ "hash": hash })).into_response())
    })
    .await
}

async fn read_blob(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path((run_id, hash)): Path<(Uuid, String)>,
    request_id: Option<Extension<RequestId>>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        if !valid_hash(&hash) {
            return Err(ApiError::bad_request(
                "A blob hash must contain exactly 64 hexadecimal characters.",
            ));
        }
        let hash = hash.to_ascii_lowercase();
        let bytes = store
            .read_blob(&scope, run_id, &hash)
            .await
            .map_err(store_error)?;
        let mut response = Bytes::from(bytes).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/octet-stream"),
        );
        Ok(response)
    })
    .await
}

async fn list_platform_records(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path(run_id): Path<Uuid>,
    request_id: Option<Extension<RequestId>>,
    query: Result<Query<KindQuery>, QueryRejection>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        let Query(query) = query.map_err(query_error)?;
        if let Some(kind) = query.kind.as_deref()
            && !valid_platform_kind(kind)
        {
            return Err(ApiError::bad_request(format!(
                "`{kind}` is not a platform record kind."
            )));
        }
        let records = store
            .list_platform_records(&scope, run_id, query.kind.as_deref())
            .await
            .map_err(store_error)?;
        let records = records.iter().map(wire_platform_record).collect::<Vec<_>>();
        Ok(Json(json!({ "records": records })).into_response())
    })
    .await
}

async fn append_platform_record(
    Extension(principal): Extension<ApiPrincipal>,
    Extension(scope): Extension<ProjectScope>,
    State(store): State<RecordLeaseStore>,
    Path(run_id): Path<Uuid>,
    request_id: Option<Extension<RequestId>>,
    payload: Result<Json<PlatformAppendRequest>, JsonRejection>,
) -> Response {
    finish(request_id, async {
        principal.require_worker_run(run_id)?;
        let Json(request) = payload.map_err(json_error)?;
        let kind = request
            .record
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request("Invalid platform record: `kind` must be a nonempty string.")
            })?;
        if !valid_platform_kind(kind) {
            return Err(ApiError::bad_request(format!(
                "`{kind}` is not a platform record kind."
            )));
        }
        let kind = kind.to_owned();
        let record = Value::Object(request.record);
        let position = match (request.execution, request.firing) {
            (Some(execution), Some(firing)) => (Some(execution), Some(firing)),
            _ => (None, None),
        };
        let stored = store
            .append_platform_record(
                &scope,
                run_id,
                &record,
                &kind,
                position.0,
                position.1,
                now_ms(),
            )
            .await
            .map_err(store_error)?;
        Ok(Json(wire_platform_record(&stored)).into_response())
    })
    .await
}

fn valid_platform_kind(kind: &str) -> bool {
    matches!(
        kind,
        "run.created"
            | "run.lifecycle"
            | "run.title"
            | "run.parent"
            | "run.archived"
            | "run.unarchived"
            | "run.superseded"
            | "run.notice"
            | "interview.answered"
            | "run.branch"
            | "git.identity"
            | "checkpoint"
            | "pull_request.created"
            | "notification.sent"
            | "run.paired"
    )
}

fn stored_record(wire: RecordWire) -> Result<LogRecord, ApiError> {
    let record = Value::Object(wire.record);
    let embedded_seq = record.get("seq").and_then(Value::as_u64);
    let embedded_recorded_at = record.get("recorded_at").and_then(Value::as_u64);
    if embedded_seq != Some(wire.seq) || embedded_recorded_at != Some(wire.recorded_at) {
        return Err(ApiError::bad_request(
            "Invalid run record: its JSON seq and recorded_at must match the outer fields.",
        ));
    }
    Ok(LogRecord {
        seq: wire.seq,
        recorded_at: wire.recorded_at,
        record,
    })
}

fn checked_owner(owner: &str) -> Result<&str, ApiError> {
    if owner.contains('\0') {
        return Err(ApiError::bad_request(
            "The owner contains a null character.",
        ));
    }
    Ok(owner)
}

fn check_log(log: &str) -> Result<(), ApiError> {
    if valid_log(log) {
        Ok(())
    } else {
        Err(ApiError::bad_request(format!(
            "`{log}` is not a run record log: expected `coordinator`, `resources` or `execution <n>`."
        )))
    }
}

fn json_error(error: JsonRejection) -> ApiError {
    ApiError::bad_request(error.body_text())
}

fn query_error(error: QueryRejection) -> ApiError {
    ApiError::bad_request(error.body_text())
}

fn store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::with_code(
            StatusCode::NOT_FOUND,
            "Run records were not found.",
            "petri_run_not_found",
        ),
        StoreError::Exists => ApiError::with_code(
            StatusCode::CONFLICT,
            "Run records already exist or the run is unavailable.",
            "petri_run_exists",
        ),
        StoreError::Leased(owner) => {
            let mut meta = Map::new();
            meta.insert("owner".to_owned(), Value::String(owner));
            ApiError::with_code_and_meta(
                StatusCode::CONFLICT,
                "Run records are leased by another owner.",
                "petri_run_leased",
                meta,
            )
        }
        StoreError::StaleOwner => ApiError::with_code(
            StatusCode::CONFLICT,
            "The owner no longer holds the run record lease.",
            "petri_stale_owner",
        ),
        StoreError::Conflict { log, seq } => {
            let mut meta = Map::new();
            meta.insert("log".to_owned(), Value::String(log));
            meta.insert("seq".to_owned(), Value::from(seq));
            ApiError::with_code_and_meta(
                StatusCode::CONFLICT,
                "The run record conflicts with the log head.",
                "petri_record_conflict",
                meta,
            )
        }
        StoreError::InvalidNumber(field) => {
            ApiError::bad_request(format!("The {field} exceeds the supported range."))
        }
        StoreError::BlobTooLarge => ApiError::with_code(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The run record blob is too large.",
            "petri_blob_too_large",
        ),
        StoreError::BlobNotFound => ApiError::with_code(
            StatusCode::NOT_FOUND,
            "The run holds no blob with this digest.",
            "petri_blob_not_found",
        ),
        StoreError::InvalidStored(_) | StoreError::BlobIntegrity | StoreError::Database => {
            tracing::error!(?error, "Run record store failed");
            ApiError::with_code(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The run record store failed; see the server log.",
                "petri_store_failed",
            )
        }
    }
}

fn finish(
    request_id: Option<Extension<RequestId>>,
    result: impl Future<Output = Result<Response, ApiError>>,
) -> impl Future<Output = Response> {
    async move {
        let request_id = request_id.map(|Extension(request_id)| request_id);
        match result.await {
            Ok(response) => response,
            Err(error) => error.encode_fabro(request_id),
        }
    }
}

#[cfg(test)]
#[path = "fb17/tests.rs"]
mod tests;
