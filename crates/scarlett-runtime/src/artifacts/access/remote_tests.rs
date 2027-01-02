use super::super::ArtifactStore;
use super::super::s3::{AwsCredentials, S3Artifacts};
use super::{AuthorizedAccess, ScopedArtifact};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::get;
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const ACCESS_KEY: &str = "test-access-key";
const SECRET_KEY: &str = "test-secret-key";
const BUCKET: &str = "artifacts-test";
const REGION: &str = "us-east-1";

#[derive(Clone, Default)]
struct ObjectState {
    objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    fail_puts: Arc<std::sync::atomic::AtomicBool>,
}

struct ServerGuard(JoinHandle<std::io::Result<()>>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn server() -> io::Result<(String, ObjectState, ServerGuard)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let state = ObjectState::default();
    let app = Router::new()
        .route("/{bucket}", get(list_objects))
        .route(
            "/{bucket}/{*key}",
            get(get_object).put(put_object).delete(delete_object),
        )
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((format!("http://{address}"), state, ServerGuard(server)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn authorize(headers: &HeaderMap, payload: &[u8]) -> Result<(), StatusCode> {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !authorization.starts_with(&format!("AWS4-HMAC-SHA256 Credential={ACCESS_KEY}/"))
        || !authorization.contains(&format!("/{REGION}/s3/aws4_request"))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    use sha2_modern::Digest;
    let expected = hex(&sha2_modern::Sha256::digest(payload));
    let actual = headers
        .get("x-amz-content-sha256")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if actual != expected {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

async fn put_object(
    Path((bucket, key)): Path<(String, String)>,
    State(state): State<ObjectState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, StatusCode> {
    if bucket != BUCKET {
        return Err(StatusCode::NOT_FOUND);
    }
    authorize(&headers, &body)?;
    if state.fail_puts.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    state
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .insert(key, body.to_vec());
    Ok(StatusCode::OK)
}

async fn get_object(
    Path((bucket, key)): Path<(String, String)>,
    State(state): State<ObjectState>,
    headers: HeaderMap,
) -> Result<Vec<u8>, StatusCode> {
    if bucket != BUCKET {
        return Err(StatusCode::NOT_FOUND);
    }
    authorize(&headers, &[])?;
    state
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .get(&key)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)
}

async fn delete_object(
    Path((bucket, key)): Path<(String, String)>,
    State(state): State<ObjectState>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    if bucket != BUCKET {
        return Err(StatusCode::NOT_FOUND);
    }
    authorize(&headers, &[])?;
    state
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .remove(&key);
    Ok(StatusCode::NO_CONTENT)
}

async fn list_objects(
    Path(bucket): Path<String>,
    State(state): State<ObjectState>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    if bucket != BUCKET {
        return Err(StatusCode::NOT_FOUND);
    }
    authorize(&headers, &[])?;
    let objects = state
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut body = String::from("<ListBucketResult>");
    for (key, bytes) in objects.iter() {
        body.push_str(&format!(
            "<Contents><Key>{key}</Key><Size>{}</Size></Contents>",
            bytes.len()
        ));
    }
    body.push_str("</ListBucketResult>");
    Ok(body)
}

fn remote(endpoint: &str) -> io::Result<S3Artifacts> {
    S3Artifacts::new(
        rig_reqwest::reqwest::Client::new(),
        Some(endpoint.to_owned()),
        BUCKET.to_owned(),
        REGION.to_owned(),
        AwsCredentials {
            access_key_id: ACCESS_KEY.to_owned(),
            secret_access_key: SECRET_KEY.to_owned(),
            session_token: None,
        },
    )
    .map_err(io::Error::other)
}

fn grant_at(root: &std::path::Path, access: &AuthorizedAccess, digest: &str) -> io::Result<()> {
    let directory = access.scope().directory();
    let shard = root.join("access").join(&directory[..2]).join(&directory);
    std::fs::create_dir_all(&shard)?;
    std::fs::write(
        shard.join(format!("{digest}.grant")),
        super::encode_grant(access.scope(), digest),
    )
}

fn object_key(access: &AuthorizedAccess, digest: &str) -> String {
    format!("artifacts/{}/{digest}", access.scope().directory())
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_mirror_survives_local_restart_and_keeps_scope_isolation() -> io::Result<()> {
    let (endpoint, state, _server) = server().await?;
    let local = tempfile::tempdir()?;
    let store = ArtifactStore::open_with_remote(local.path(), remote(&endpoint)?)?;
    let mine = AuthorizedAccess::for_verified_project("org-a", "project-1", None)?;
    let other = AuthorizedAccess::for_verified_project("org-b", "project-1", None)?;
    let digest = store.put_scoped(&mine, b"mirrored bytes")?;
    let key = object_key(&mine, &digest);
    let mirrored = state
        .objects
        .lock()
        .expect("object mutex")
        .get(&key)
        .cloned();
    assert_eq!(mirrored.as_deref(), Some(b"mirrored bytes".as_slice()));
    state
        .objects
        .lock()
        .expect("object mutex")
        .insert(key.clone(), b"tampered remote bytes".to_vec());

    let rejected_root = tempfile::tempdir()?;
    let rejected = ArtifactStore::open_with_remote(rejected_root.path(), remote(&endpoint)?)?;
    grant_at(rejected_root.path(), &mine, &digest)?;
    let error = rejected
        .get_scoped(&digest, &mine)
        .err()
        .ok_or_else(|| io::Error::other("tampered remote object was accepted"))?;
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    state
        .objects
        .lock()
        .expect("object mutex")
        .insert(key, b"mirrored bytes".to_vec());

    let restarted_root = tempfile::tempdir()?;
    let restarted = ArtifactStore::open_with_remote(restarted_root.path(), remote(&endpoint)?)?;
    grant_at(restarted_root.path(), &mine, &digest)?;
    assert_eq!(restarted.get_scoped(&digest, &mine)?, b"mirrored bytes");
    assert_eq!(restarted.scoped_bytes(&digest, &mine)?, Some(14));
    assert_eq!(
        restarted.list_scoped(&mine)?,
        vec![ScopedArtifact {
            digest: digest.clone(),
            bytes: 14,
        }]
    );
    assert_eq!(restarted.list_scoped(&other)?, []);
    assert_eq!(
        restarted
            .get_scoped(&digest, &other)
            .err()
            .map(|error| error.kind()),
        Some(io::ErrorKind::PermissionDenied)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_remote_mirror_publishes_no_grant_and_keeps_existing_grants() -> io::Result<()> {
    let (endpoint, state, _server) = server().await?;
    let local = tempfile::tempdir()?;
    let store = ArtifactStore::open_with_remote(local.path(), remote(&endpoint)?)?;
    let mine = AuthorizedAccess::for_verified_project("org-a", "project-1", None)?;

    state
        .fail_puts
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let unpublished = b"never mirrored bytes";
    let digest = blake3::hash(unpublished).to_hex().to_string();
    let error = store
        .put_scoped(&mine, unpublished)
        .err()
        .ok_or_else(|| io::Error::other("failed mirror was reported as published"))?;
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    assert_eq!(store.list_scoped(&mine)?, []);
    assert_eq!(store.scoped_bytes(&digest, &mine)?, None);
    assert_eq!(
        store
            .get_scoped(&digest, &mine)
            .err()
            .map(|error| error.kind()),
        Some(io::ErrorKind::PermissionDenied)
    );

    state
        .fail_puts
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let published = b"mirrored once";
    let digest = store.put_scoped(&mine, published)?;
    state
        .fail_puts
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(store.put_scoped(&mine, published).is_err());
    assert_eq!(store.get_scoped(&digest, &mine)?, published);
    assert_eq!(
        store.list_scoped(&mine)?,
        vec![ScopedArtifact {
            digest,
            bytes: published.len() as u64,
        }]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_objects_stay_unreadable_without_a_scope_grant() -> io::Result<()> {
    let (endpoint, _state, _server) = server().await?;
    let writer_root = tempfile::tempdir()?;
    let writer = ArtifactStore::open_with_remote(writer_root.path(), remote(&endpoint)?)?;
    let mine = AuthorizedAccess::for_verified_project("org-a", "project-1", None)?;
    let digest = writer.put_scoped(&mine, b"published elsewhere")?;

    let reader_root = tempfile::tempdir()?;
    let reader = ArtifactStore::open_with_remote(reader_root.path(), remote(&endpoint)?)?;
    assert_eq!(
        reader
            .get_scoped(&digest, &mine)
            .err()
            .map(|error| error.kind()),
        Some(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(reader.list_scoped(&mine)?, []);
    assert_eq!(reader.scoped_bytes(&digest, &mine)?, None);

    grant_at(reader_root.path(), &mine, &digest)?;
    assert_eq!(reader.get_scoped(&digest, &mine)?, b"published elsewhere");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_probe_round_trip_verifies_and_cleans_up() -> io::Result<()> {
    let (endpoint, state, _server) = server().await?;
    let store = remote(&endpoint)?;
    store.verify().await.map_err(io::Error::other)?;
    assert!(state.objects.lock().expect("object mutex").is_empty());
    Ok(())
}
