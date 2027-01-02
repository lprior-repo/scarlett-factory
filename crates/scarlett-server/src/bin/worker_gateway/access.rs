use std::{collections::HashSet, path::PathBuf, sync::Arc};

use anyhow::Context;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Extension, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

const MAX_MANIFEST_BYTES: usize = 1_048_576;
const MAX_MANIFEST_ENTRIES: usize = 4096;
const MAX_RENEW_BODY_BYTES: usize = 4096;
const MAX_ARTIFACTS_PER_ENTRY: usize = 4096;
const MAX_ARTIFACT_BINDING_BYTES: usize = b"SCARLETT-CALLER-SCOPE-V1:".len() + 4 + (2 * 256) + 64;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Renewal {
    provider_run_id: String,
    not_after_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntry {
    worker_id: String,
    certificate_sha256: String,
    reservation_id: String,
    generation: i64,
    owner_id: String,
    work_id: String,
    repo_id: String,
    artifacts: Vec<String>,
    artifact_binding: String,
    #[serde(default)]
    renewal: Option<Renewal>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RenewalRequest {
    worker_id: String,
    work_id: String,
    repo_id: String,
    reservation_id: String,
    generation: i64,
    provider_run_id: String,
}

#[derive(Clone, Debug, Serialize)]
struct RenewalResponse {
    lease_expires_at_ms: i64,
}

struct RenewalAuthorization<'a> {
    fence: scarlett_runtime::pg::fleet::ReservationFence,
    provider_run_id: &'a str,
    not_after_ms: i64,
}
#[derive(Clone, Debug, Serialize)]
struct Grant {
    worker_id: String,
    work_id: String,
    repo_id: String,
    reservation_id: String,
    generation: i64,
    artifacts: Vec<String>,
    lease_expires_at_ms: i64,
}

#[derive(Clone)]
struct GatewayState {
    pool: PgPool,
    manifest: Arc<Vec<ManifestEntry>>,
    artifact_store: Arc<scarlett_runtime::artifacts::ArtifactStore>,
    artifact_reads: Arc<tokio::sync::Semaphore>,
}

pub fn router(pool: PgPool, manifest: &[u8], artifact_root: PathBuf) -> anyhow::Result<Router> {
    router_with_remote(pool, manifest, artifact_root, None)
}

pub fn router_with_remote(
    pool: PgPool,
    manifest: &[u8],
    artifact_root: PathBuf,
    remote: Option<Arc<scarlett_runtime::artifacts::s3::S3Artifacts>>,
) -> anyhow::Result<Router> {
    let store = scarlett_runtime::artifacts::ArtifactStore::open(&artifact_root)
        .context("could not open artifact store")?;
    let store = match remote {
        Some(remote) => store.with_remote(remote),
        None => store,
    };
    router_with_store(pool, manifest, store)
}

fn router_with_store(
    pool: PgPool,
    manifest: &[u8],
    artifact_store: scarlett_runtime::artifacts::ArtifactStore,
) -> anyhow::Result<Router> {
    let entries = parse_manifest(manifest)?;
    for entry in &entries {
        let binding = STANDARD
            .decode(&entry.artifact_binding)
            .context("manifest artifact binding is not standard base64")?;
        let access = artifact_store
            .authorize_signed_binding(&binding)
            .context("manifest artifact binding is invalid")?;
        anyhow::ensure!(
            access.scope().tenant() == entry.owner_id && access.scope().resource() == entry.repo_id,
            "manifest artifact binding does not authorize its owner and repository"
        );
    }
    Ok(Router::new()
        .route("/v1/grant", get(grant))
        .route("/v1/artifacts/{digest}", get(artifact))
        .route(
            "/v1/lease/renew",
            post(renew).layer(DefaultBodyLimit::max(MAX_RENEW_BODY_BYTES)),
        )
        .with_state(GatewayState {
            pool,
            manifest: Arc::new(entries),
            artifact_store: Arc::new(artifact_store),
            artifact_reads: Arc::new(tokio::sync::Semaphore::new(4)),
        }))
}

fn parse_manifest(bytes: &[u8]) -> anyhow::Result<Vec<ManifestEntry>> {
    anyhow::ensure!(
        bytes.len() <= MAX_MANIFEST_BYTES,
        "manifest exceeds size limit"
    );
    let entries: Vec<ManifestEntry> = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        entries.len() <= MAX_MANIFEST_ENTRIES,
        "manifest has too many entries"
    );
    let mut workers = HashSet::with_capacity(entries.len());
    let mut certificates = HashSet::with_capacity(entries.len());
    for entry in &entries {
        anyhow::ensure!(
            valid_id(&entry.worker_id)
                && valid_digest(&entry.certificate_sha256)
                && valid_id(&entry.reservation_id)
                && entry.generation > 0
                && valid_id(&entry.owner_id)
                && valid_id(&entry.work_id)
                && valid_id(&entry.repo_id),
            "manifest entry has an invalid field"
        );
        anyhow::ensure!(
            workers.insert(&entry.worker_id) && certificates.insert(&entry.certificate_sha256),
            "manifest worker and certificate identities must be unique"
        );
        anyhow::ensure!(
            STANDARD.decode(&entry.artifact_binding).is_ok_and(
                |binding| !binding.is_empty() && binding.len() <= MAX_ARTIFACT_BINDING_BYTES
            ),
            "manifest artifact binding is not bounded standard base64"
        );
        if let Some(renewal) = &entry.renewal {
            anyhow::ensure!(
                [
                    entry.worker_id.as_str(),
                    entry.reservation_id.as_str(),
                    entry.owner_id.as_str(),
                    entry.work_id.as_str(),
                    entry.repo_id.as_str(),
                    renewal.provider_run_id.as_str(),
                ]
                .iter()
                .all(|value| valid_fleet_identity(value))
                    && entry.generation > 0
                    && renewal.not_after_ms > 0,
                "manifest renewal configuration has an invalid field"
            );
        }
        anyhow::ensure!(
            entry.artifacts.len() <= MAX_ARTIFACTS_PER_ENTRY,
            "manifest entry has too many artifacts"
        );
        let mut artifacts = HashSet::with_capacity(entry.artifacts.len());
        anyhow::ensure!(
            entry
                .artifacts
                .iter()
                .all(|digest| valid_digest(digest) && artifacts.insert(digest)),
            "manifest entry has an invalid or duplicate artifact digest"
        );
    }
    Ok(entries)
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && value.bytes().all(|byte| !byte.is_ascii_control())
}

fn valid_fleet_identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn entry_for<'a>(manifest: &'a [ManifestEntry], certificate: &str) -> Option<&'a ManifestEntry> {
    if !valid_digest(certificate) {
        return None;
    }
    manifest
        .iter()
        .find(|entry| entry.certificate_sha256 == certificate)
}

fn artifact_allowed(manifest: &[ManifestEntry], certificate: &str, digest: &str) -> bool {
    valid_digest(digest)
        && entry_for(manifest, certificate)
            .is_some_and(|entry| entry.artifacts.iter().any(|allowed| allowed == digest))
}

async fn running_grant(pool: &PgPool, entry: &ManifestEntry) -> Result<Option<Grant>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT worker_id, work_id, repo_id, reservation_id, generation, lease_expires_at_ms
         FROM public.scarlett_fleet_reservations
         WHERE reservation_id = $1
           AND generation = $2
           AND owner_id = $3
           AND work_id = $4
           AND repo_id = $5
           AND worker_id = $6
           AND status = 'running'
           AND lease_expires_at_ms > (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint",
    )
    .bind(&entry.reservation_id)
    .bind(entry.generation)
    .bind(&entry.owner_id)
    .bind(&entry.work_id)
    .bind(&entry.repo_id)
    .bind(&entry.worker_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Grant {
            worker_id: row.try_get("worker_id")?,
            work_id: row.try_get("work_id")?,
            repo_id: row.try_get("repo_id")?,
            reservation_id: row.try_get("reservation_id")?,
            generation: row.try_get("generation")?,
            artifacts: entry.artifacts.clone(),
            lease_expires_at_ms: row.try_get("lease_expires_at_ms")?,
        })
    })
    .transpose()
}

async fn grant(
    State(state): State<GatewayState>,
    Extension(certificate): Extension<String>,
) -> Response {
    let Some(entry) = entry_for(&state.manifest, &certificate) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match running_grant(&state.pool, entry).await {
        Ok(Some(grant)) => Json(grant).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn authorize_renewal<'a>(
    entry: &'a ManifestEntry,
    request: &RenewalRequest,
) -> Option<RenewalAuthorization<'a>> {
    if request.worker_id != entry.worker_id
        || request.work_id != entry.work_id
        || request.repo_id != entry.repo_id
        || request.reservation_id != entry.reservation_id
        || request.generation != entry.generation
    {
        return None;
    }
    let renewal = entry.renewal.as_ref()?;
    if request.provider_run_id != renewal.provider_run_id {
        return None;
    }
    Some(RenewalAuthorization {
        fence: scarlett_runtime::pg::fleet::ReservationFence {
            reservation_id: entry.reservation_id.clone(),
            generation: entry.generation,
            owner_id: entry.owner_id.clone(),
            work_id: entry.work_id.clone(),
            repo_id: entry.repo_id.clone(),
            worker_id: Some(entry.worker_id.clone()),
        },
        provider_run_id: &renewal.provider_run_id,
        not_after_ms: renewal.not_after_ms,
    })
}

async fn renew(
    State(state): State<GatewayState>,
    Extension(certificate): Extension<String>,
    Json(request): Json<RenewalRequest>,
) -> Response {
    let Some(entry) = entry_for(&state.manifest, &certificate) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !valid_fleet_identity(&request.worker_id)
        || !valid_fleet_identity(&request.work_id)
        || !valid_fleet_identity(&request.repo_id)
        || !valid_fleet_identity(&request.reservation_id)
        || !valid_fleet_identity(&request.provider_run_id)
        || request.generation < 1
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(authorization) = authorize_renewal(entry, &request) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match scarlett_runtime::pg::fleet::renew_worker_lease(
        &state.pool,
        "public",
        &authorization.fence,
        authorization.provider_run_id,
        authorization.not_after_ms,
    )
    .await
    {
        Ok(Some(lease_expires_at_ms)) => Json(RenewalResponse {
            lease_expires_at_ms,
        })
        .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
async fn artifact(
    State(state): State<GatewayState>,
    Extension(certificate): Extension<String>,
    Path(digest): Path<String>,
) -> Response {
    let Some(entry) = entry_for(&state.manifest, &certificate) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !artifact_allowed(&state.manifest, &certificate, &digest) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match running_grant(&state.pool, entry).await {
        Ok(Some(_)) => {}
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let binding = match STANDARD.decode(&entry.artifact_binding) {
        Ok(binding) => binding,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let permit = match state.artifact_reads.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let artifact_store = state.artifact_store.clone();
    let digest_for_read = digest.clone();
    let read = tokio::task::spawn_blocking(move || {
        let access = artifact_store.authorize_signed_binding(&binding)?;
        artifact_store
            .get_scoped(&digest_for_read, &access)
            .map(|bytes| (bytes, permit))
    })
    .await;
    match read {
        Ok(Ok((bytes, permit))) => match running_grant(&state.pool, entry).await {
            Ok(Some(_)) => artifact_response(bytes, permit),
            Ok(None) => StatusCode::NOT_FOUND.into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
        Ok(Err(error))
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::InvalidData
                    | std::io::ErrorKind::InvalidInput
            ) =>
        {
            StatusCode::NOT_FOUND.into_response()
        }
        Ok(Err(_)) | Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn artifact_response(bytes: Vec<u8>, permit: tokio::sync::OwnedSemaphorePermit) -> Response {
    let body = axum::body::Body::from(bytes).map_frame(move |frame| {
        let _permit = &permit;
        frame
    });
    let mut response = Response::new(axum::body::Body::new(body));
    *response.status_mut() = StatusCode::OK;
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    type RemoteObjects = Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>;

    fn authorize_remote(headers: &axum::http::HeaderMap, payload: &[u8]) -> Result<(), StatusCode> {
        use sha2::Digest as _;
        let authorization = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !authorization.starts_with("AWS4-HMAC-SHA256 Credential=gateway-test/")
            || !authorization.contains("/us-east-1/s3/aws4_request")
        {
            return Err(StatusCode::FORBIDDEN);
        }
        let expected = sha2::Sha256::digest(payload)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let actual = headers
            .get("x-amz-content-sha256")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if actual != expected {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(())
    }

    async fn remote_object_server() -> (String, RemoteObjects) {
        async fn put_object(
            Path((bucket, key)): Path<(String, String)>,
            State(objects): State<RemoteObjects>,
            headers: axum::http::HeaderMap,
            body: axum::body::Bytes,
        ) -> Result<StatusCode, StatusCode> {
            if bucket != "gateway-test" {
                return Err(StatusCode::NOT_FOUND);
            }
            authorize_remote(&headers, &body)?;
            objects
                .lock()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .insert(key, body.to_vec());
            Ok(StatusCode::OK)
        }
        async fn get_object(
            Path((bucket, key)): Path<(String, String)>,
            State(objects): State<RemoteObjects>,
            headers: axum::http::HeaderMap,
        ) -> Result<Vec<u8>, StatusCode> {
            if bucket != "gateway-test" {
                return Err(StatusCode::NOT_FOUND);
            }
            authorize_remote(&headers, &[])?;
            objects
                .lock()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .get(&key)
                .cloned()
                .ok_or(StatusCode::NOT_FOUND)
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind remote object server");
        let address = listener.local_addr().expect("remote object address");
        let objects = RemoteObjects::default();
        let app = Router::new()
            .route("/{bucket}/{*key}", get(get_object).put(put_object))
            .with_state(objects.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (format!("http://{address}"), objects)
    }

    fn test_remote(endpoint: &str) -> Arc<scarlett_runtime::artifacts::s3::S3Artifacts> {
        Arc::new(
            scarlett_runtime::artifacts::s3::S3Artifacts::new(
                rig_reqwest::reqwest::Client::new(),
                Some(endpoint.to_owned()),
                "gateway-test".to_owned(),
                "us-east-1".to_owned(),
                scarlett_runtime::artifacts::s3::AwsCredentials {
                    access_key_id: "gateway-test".to_owned(),
                    secret_access_key: "**redacted**".to_owned(),
                    session_token: None,
                },
            )
            .expect("test remote artifacts"),
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remote_artifact_reads_require_a_local_scope_grant() {
        let (endpoint, objects) = remote_object_server().await;
        let writer_root = tempfile::tempdir().expect("writer root");
        let writer = test_store(writer_root.path()).with_remote(test_remote(&endpoint));
        let access = test_access(&writer, "owner-1", "repo-1");
        let content = b"remote only artifact";
        let digest = writer
            .put_scoped(&access, content)
            .expect("publish mirrored artifact");
        assert_eq!(objects.lock().expect("remote object mutex").len(), 1);

        let reader_root = tempfile::tempdir().expect("reader root");
        let reader = test_store(reader_root.path()).with_remote(test_remote(&endpoint));
        assert_eq!(
            reader
                .get_scoped(&digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::PermissionDenied)
        );

        reader
            .put_scoped(&access, content)
            .expect("publish reader grant");
        for directory in ["objects", "indexes"] {
            std::fs::remove_dir_all(reader_root.path().join(directory).join(&digest[..2]))
                .expect("remove cached artifact");
        }
        for _ in 0..4 {
            assert_eq!(
                reader
                    .get_scoped(&digest, &access)
                    .expect("granted remote read"),
                content.to_vec()
            );
            for directory in ["objects", "indexes"] {
                std::fs::remove_dir_all(reader_root.path().join(directory).join(&digest[..2]))
                    .expect("remove cached artifact");
            }
        }

        let foreign = test_access(&reader, "other-owner", "repo-1");
        assert_eq!(
            reader
                .get_scoped(&digest, &foreign)
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::PermissionDenied)
        );
    }

    fn valid_entry() -> serde_json::Value {
        let binding = test_binding("owner-1", "repo-1");
        serde_json::json!({
            "worker_id": "worker-1",
            "certificate_sha256": "a".repeat(64),
            "reservation_id": "reservation-1",
            "generation": 3,
            "owner_id": "owner-1",
            "work_id": "work-1",
            "repo_id": "repo-1",
            "artifacts": ["b".repeat(64)],
            "artifact_binding": STANDARD.encode(binding)
        })
    }

    fn renewal_entry() -> ManifestEntry {
        let mut value = valid_entry();
        value["renewal"] = serde_json::json!({
            "provider_run_id": "provider-run-1",
            "not_after_ms": 1_900_000_000_000_i64
        });
        serde_json::from_value(value).expect("valid renewal entry")
    }

    fn renewal_request() -> RenewalRequest {
        RenewalRequest {
            worker_id: "worker-1".to_owned(),
            work_id: "work-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            reservation_id: "reservation-1".to_owned(),
            generation: 3,
            provider_run_id: "provider-run-1".to_owned(),
        }
    }

    fn test_binding(owner: &str, repo: &str) -> Vec<u8> {
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).expect("test key");
        let scope = scarlett_runtime::artifacts::access::ArtifactAccessScope::new(owner, repo)
            .expect("test scope");
        let signature = key.sign(&scarlett_runtime::artifacts::access::signed_scope_payload(
            &scope,
        ));
        scarlett_runtime::artifacts::access::encode_signed_binding(&scope, signature.as_ref())
            .expect("test binding")
    }

    fn test_store(root: &std::path::Path) -> scarlett_runtime::artifacts::ArtifactStore {
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).expect("test key");
        scarlett_runtime::artifacts::ArtifactStore::initialize_with_trusted_caller_authority(
            root,
            key.public_key().as_ref(),
        )
        .expect("test store")
    }

    fn test_access(
        store: &scarlett_runtime::artifacts::ArtifactStore,
        owner: &str,
        repo: &str,
    ) -> scarlett_runtime::artifacts::access::AuthorizedAccess {
        store
            .authorize_signed_binding(&test_binding(owner, repo))
            .expect("test artifact access")
    }

    #[test]
    fn renewal_contract_accepts_opt_in_and_rejects_unknown_or_malformed_fields() {
        let mut opted_in = valid_entry();
        opted_in["renewal"] = serde_json::json!({
            "provider_run_id": "provider-run-1",
            "not_after_ms": 1_900_000_000_000_i64
        });
        let encoded = serde_json::to_vec(&vec![opted_in]).expect("serialize manifest");
        assert_eq!(
            parse_manifest(&encoded)
                .expect("valid renewal manifest")
                .len(),
            1
        );

        let mut request = serde_json::json!({
            "worker_id": "worker-1",
            "work_id": "work-1",
            "repo_id": "repo-1",
            "reservation_id": "reservation-1",
            "generation": 3,
            "provider_run_id": "provider-run-1"
        });
        request["unexpected"] = true.into();
        assert!(serde_json::from_value::<RenewalRequest>(request).is_err());

        let request = serde_json::json!({
            "worker_id": "worker-1",
            "work_id": "work-1",
            "repo_id": "repo-1",
            "reservation_id": "reservation-1",
            "generation": 3
        });
        assert!(serde_json::from_value::<RenewalRequest>(request).is_err());

        let mut entry = valid_entry();
        entry["renewal"] = serde_json::json!({
            "provider_run_id": "provider run",
            "not_after_ms": 1_900_000_000_000_i64
        });
        assert!(
            parse_manifest(&serde_json::to_vec(&vec![entry]).expect("serialize manifest")).is_err()
        );

        let mut entry = valid_entry();
        entry["renewal"] = serde_json::json!({
            "provider_run_id": "provider-run-1",
            "not_after_ms": 0
        });
        assert!(
            parse_manifest(&serde_json::to_vec(&vec![entry]).expect("serialize manifest")).is_err()
        );

        let mut entry = valid_entry();
        entry["renewal"] = serde_json::json!({
            "provider_run_id": "provider-run-1",
            "not_after_ms": 1_900_000_000_000_i64,
            "unexpected": true
        });
        assert!(
            parse_manifest(&serde_json::to_vec(&vec![entry]).expect("serialize manifest")).is_err()
        );
    }

    #[test]
    fn renewal_requires_opt_in_and_exact_manifest_identity() {
        let entry = renewal_entry();
        let authorized = authorize_renewal(&entry, &renewal_request()).expect("renewal authorized");
        assert_eq!(authorized.fence.reservation_id, "reservation-1");
        assert_eq!(authorized.fence.owner_id, "owner-1");
        assert_eq!(authorized.fence.worker_id.as_deref(), Some("worker-1"));
        assert_eq!(authorized.provider_run_id, "provider-run-1");
        assert_eq!(authorized.not_after_ms, 1_900_000_000_000);

        let mut request = renewal_request();
        request.worker_id = "other-worker".to_owned();
        assert!(authorize_renewal(&entry, &request).is_none());
        let mut request = renewal_request();
        request.work_id = "other-work".to_owned();
        assert!(authorize_renewal(&entry, &request).is_none());
        let mut request = renewal_request();
        request.repo_id = "other-repo".to_owned();
        assert!(authorize_renewal(&entry, &request).is_none());
        let mut request = renewal_request();
        request.reservation_id = "other-reservation".to_owned();
        assert!(authorize_renewal(&entry, &request).is_none());
        let mut request = renewal_request();
        request.generation += 1;
        assert!(authorize_renewal(&entry, &request).is_none());
        let mut request = renewal_request();
        request.provider_run_id = "other-run".to_owned();
        assert!(authorize_renewal(&entry, &request).is_none());

        let mut entry_without_renewal = entry;
        entry_without_renewal.renewal = None;
        assert!(authorize_renewal(&entry_without_renewal, &renewal_request()).is_none());
    }

    #[test]
    fn validates_manifest_and_rejects_invalid_fences_and_digests() {
        let valid = serde_json::to_vec(&vec![valid_entry()]).expect("serialize manifest");
        assert!(parse_manifest(&valid).is_ok());

        for mutation in 0..5 {
            let mut entry = valid_entry();
            match mutation {
                0 => entry["certificate_sha256"] = "A".repeat(64).into(),
                1 => entry["generation"] = 0.into(),
                2 => entry["artifacts"] = serde_json::json!(["../secret"]),
                3 => entry["artifact_binding"] = "%%%".into(),
                _ => entry["unexpected"] = true.into(),
            }
            let bytes = serde_json::to_vec(&vec![entry]).expect("serialize manifest");
            assert!(parse_manifest(&bytes).is_err());
        }

        let mut duplicate_worker = valid_entry();
        duplicate_worker["certificate_sha256"] = "c".repeat(64).into();
        let bytes =
            serde_json::to_vec(&vec![valid_entry(), duplicate_worker]).expect("serialize manifest");
        assert!(parse_manifest(&bytes).is_err());
    }

    #[test]
    fn denies_unknown_certificates_and_unlisted_artifacts() {
        let entries =
            parse_manifest(&serde_json::to_vec(&vec![valid_entry()]).expect("serialize manifest"))
                .expect("valid manifest");
        assert!(entry_for(&entries, &"c".repeat(64)).is_none());
        assert!(entry_for(&entries, "A".repeat(64).as_str()).is_none());
        let certificate = "a".repeat(64);
        let listed_digest = "b".repeat(64);
        assert!(artifact_allowed(&entries, &certificate, &listed_digest));
        assert!(!artifact_allowed(&entries, &"c".repeat(64), &listed_digest));
        assert!(!artifact_allowed(&entries, &certificate, &"d".repeat(64)));
        assert!(!artifact_allowed(&entries, &certificate, "../secret"));
    }

    #[tokio::test]
    async fn artifact_response_holds_reader_permit_until_body_is_dropped() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = semaphore.clone().try_acquire_owned().expect("acquire slot");
        let response = artifact_response(b"slow payload".to_vec(), permit);
        assert!(semaphore.clone().try_acquire_owned().is_err());
        let body = response.into_body();
        let collected = body.collect().await.expect("collect payload");
        assert_eq!(collected.to_bytes(), "slow payload");
        let payload_permit = semaphore
            .clone()
            .try_acquire_owned()
            .expect("body no longer owns payload");
        drop(payload_permit);
    }

    #[tokio::test]
    async fn serves_only_indexed_scoped_store_objects() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let store = test_store(directory.path());
        let access = test_access(&store, "owner-1", "repo-1");
        let content = b"verified artifact";
        let digest = store
            .put_scoped(&access, content)
            .expect("publish scoped artifact");
        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .expect("read checked artifact"),
            content.to_vec()
        );
        let above_older_gateway_cap = vec![0x5a; 8 * 1024 * 1024 + 1];
        let large_digest = store
            .put_scoped(&access, &above_older_gateway_cap)
            .expect("publish artifact within native store cap");
        let response_payload = store
            .get_scoped(&large_digest, &access)
            .expect("read artifact within native cap");
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .try_acquire_owned()
            .expect("acquire artifact response slot");
        let response = artifact_response(response_payload, permit);
        assert_eq!(response.status(), StatusCode::OK);
        let response = response
            .into_body()
            .collect()
            .await
            .expect("collect artifact response");
        assert_eq!(response.to_bytes(), above_older_gateway_cap);

        let other_access = test_access(&store, "owner-1", "other-repo");
        let other_digest = store
            .put_scoped(&other_access, b"other scope")
            .expect("publish other scope");
        assert!(store.get_scoped(&other_digest, &access).is_err());
        let other_owner = test_access(&store, "other-owner", "repo-1");
        assert!(store.get_scoped(&digest, &other_owner).is_err());
    }

    #[test]
    fn refuses_missing_or_corrupt_indexes_and_preserves_corruption() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let store = test_store(directory.path());
        let access = test_access(&store, "owner-1", "repo-1");
        let digest = store
            .put_scoped(&access, b"indexed artifact")
            .expect("publish artifact");
        let index = directory
            .path()
            .join("indexes")
            .join(&digest[..2])
            .join(format!("{digest}.rkyv"));

        std::fs::remove_file(&index).expect("remove index");
        assert!(store.get_scoped(&digest, &access).is_err());
        assert!(
            directory
                .path()
                .join("objects")
                .join(&digest[..2])
                .join(&digest)
                .is_file()
        );
        store
            .put_scoped(&access, b"indexed artifact")
            .expect("repair missing index");
        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .expect("read repaired artifact"),
            b"indexed artifact"
        );

        std::fs::write(&index, b"corrupt index").expect("corrupt index");
        assert!(store.get_scoped(&digest, &access).is_err());
        assert!(
            directory
                .path()
                .join("objects")
                .join(&digest[..2])
                .join(&digest)
                .is_file()
        );
        let quarantine = directory
            .path()
            .join("quarantine")
            .join("indexes")
            .join(&digest[..2])
            .join(format!("{digest}.rkyv"));
        assert_eq!(
            std::fs::read(&quarantine).expect("preserved corrupt index"),
            b"corrupt index"
        );
        store
            .put_scoped(&access, b"indexed artifact")
            .expect("repair corrupt index");
        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .expect("read repaired artifact"),
            b"indexed artifact"
        );
    }
}
