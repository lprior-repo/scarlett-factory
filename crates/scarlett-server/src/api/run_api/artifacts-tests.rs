use std::collections::HashMap;
use std::sync::Mutex;

use async_zip::base::read::mem::ZipFileReader;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use futures_util::io::AsyncReadExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use std::io;

use async_trait::async_trait;
use axum::body::Bytes;
use uuid::Uuid;

use crate::units::contract::{ApiPrincipal, PrincipalKind, ProjectScope};

use super::git::GitWorkspace;
use super::ports::*;
use super::*;

const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const OTHER_RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const PROJECT: ProjectId = ProjectId(uuid::Uuid::from_u128(1));
const OTHER_PROJECT: ProjectId = ProjectId(uuid::Uuid::from_u128(2));
const HELLO_HASH: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

type HistoricalMap = HashMap<(String, String, u32, String), Vec<u8>>;

const ORG: &str = "test-org";

fn storage_key(caller: &Caller, run_id: RunId) -> String {
    format!("{}:{}:{run_id}", caller.org, caller.project_key())
}

fn caller() -> Caller {
    Caller {
        org: Arc::from(ORG),
        project: PROJECT,
        principal: Principal::User,
    }
}

#[derive(Default)]
struct MemoryStore {
    blobs: Mutex<HashMap<(String, String), Vec<u8>>>,
    fail_cleanup: Mutex<bool>,
    captures: Mutex<HashMap<(String, String), Vec<u8>>>,
    historical: Mutex<HistoricalMap>,
    fail_listing: Mutex<bool>,
}

#[async_trait]
impl ArtifactStorePort for MemoryStore {
    async fn write_blob(
        &self,
        caller: &Caller,
        run_id: RunId,
        bytes: &[u8],
    ) -> Result<String, ArtifactError> {
        let hash = sha2::Sha256::digest(bytes);
        let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        self.blobs
            .lock()
            .map_err(|_| store_error())?
            .insert((storage_key(caller, run_id), hash.clone()), bytes.to_vec());
        Ok(hash)
    }

    async fn read_blob(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        Ok(self
            .blobs
            .lock()
            .map_err(|_| store_error())?
            .get(&(storage_key(caller, run_id), hash.to_string()))
            .cloned())
    }

    async fn put_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        expected: &str,
        bytes: &[u8],
    ) -> Result<bool, ArtifactError> {
        let actual = sha2::Sha256::digest(bytes);
        let actual = actual
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if actual != expected {
            return Ok(false);
        }
        self.captures.lock().map_err(|_| store_error())?.insert(
            (storage_key(caller, run_id), expected.to_string()),
            bytes.to_vec(),
        );
        Ok(true)
    }

    async fn read_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        Ok(self
            .captures
            .lock()
            .map_err(|_| store_error())?
            .get(&(storage_key(caller, run_id), hash.to_string()))
            .cloned())
    }

    async fn delete_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<(), ArtifactError> {
        if *self.fail_cleanup.lock().map_err(|_| store_error())? {
            return Err(store_error());
        }
        self.captures
            .lock()
            .map_err(|_| store_error())?
            .remove(&(storage_key(caller, run_id), hash.to_string()));
        Ok(())
    }

    async fn list_historical(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Vec<StoredArtifact>, ArtifactError> {
        if *self.fail_listing.lock().map_err(|_| store_error())? {
            return Err(store_error());
        }
        let prefix = storage_key(caller, run_id);
        let mut entries = self
            .historical
            .lock()
            .map_err(|_| store_error())?
            .iter()
            .filter(|((run, ..), _)| run == &prefix)
            .map(|((_, stage, retry, path), bytes)| {
                Ok(StoredArtifact {
                    stage_id: StageId::parse(stage)?,
                    retry: *retry,
                    relative_path: path.clone(),
                    size: bytes.len() as u64,
                })
            })
            .collect::<Result<Vec<_>, ArtifactError>>()?;
        entries.sort_by(|left, right| {
            (&left.stage_id, left.retry, &left.relative_path).cmp(&(
                &right.stage_id,
                right.retry,
                &right.relative_path,
            ))
        });
        Ok(entries)
    }

    async fn read_historical(
        &self,
        caller: &Caller,
        run_id: RunId,
        stage_id: &StageId,
        retry: u32,
        path: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        let key = (
            storage_key(caller, run_id),
            stage_id.to_string(),
            retry,
            path.to_string(),
        );
        Ok(self
            .historical
            .lock()
            .map_err(|_| store_error())?
            .get(&key)
            .cloned())
    }
}

fn store_error() -> ArtifactError {
    ArtifactError::internal("store failed")
}

use sha2::Digest as _;

struct Fixture {
    app: Router,
    store: Arc<MemoryStore>,
    runs: Arc<FakeRuns>,
    ports: Arc<FixturePorts>,
}

struct FakeRuns {
    projections: Mutex<HashMap<String, RunProjection>>,
    after_capture: Mutex<AfterCapture>,
}

#[derive(Clone, Copy)]
enum AfterCapture {
    Projection,
    Missing,
    Failure,
}

#[async_trait]
impl RunPort for FakeRuns {
    async fn projection(
        &self,
        caller: Caller,
        run_id: RunId,
    ) -> Result<RunProjection, ArtifactError> {
        if caller.project != PROJECT {
            return Err(ArtifactError::run_not_found());
        }
        self.projections
            .lock()
            .map_err(|_| store_error())?
            .get(&run_id.to_string())
            .cloned()
            .ok_or_else(|| ArtifactError::not_found("Run not found."))
    }

    async fn confirm_after_capture(
        &self,
        caller: Caller,
        run_id: RunId,
    ) -> Result<Option<RunProjection>, ArtifactError> {
        let action = *self.after_capture.lock().map_err(|_| store_error())?;
        match action {
            AfterCapture::Projection => self.projection(caller, run_id).await.map(Some),
            AfterCapture::Missing => Ok(None),
            AfterCapture::Failure => Err(ArtifactError::internal("lookup failed")),
        }
    }
}

#[derive(Default)]
struct FixturePorts {
    base: Mutex<Option<BaseCommit>>,
    final_diff: Mutex<Option<FinalDiffResult>>,
}

#[async_trait]
impl BaseCommitPort for FixturePorts {
    async fn base_commit(
        &self,
        _caller: &Caller,
        _run_id: RunId,
    ) -> Result<Option<BaseCommit>, ArtifactError> {
        Ok(self.base.lock().map_err(|_| store_error())?.clone())
    }
}

#[async_trait]
impl FinalDiffPort for FixturePorts {
    async fn final_diff(
        &self,
        _caller: &Caller,
        _run_id: RunId,
    ) -> Result<Option<FinalDiffResult>, ArtifactError> {
        Ok(self.final_diff.lock().map_err(|_| store_error())?.clone())
    }
}

#[async_trait]
impl WorkspacePort for FixturePorts {
    async fn open(
        &self,
        _caller: &Caller,
        _run_id: RunId,
    ) -> Result<Arc<dyn GitWorkspace>, ArtifactError> {
        Err(ArtifactError::workspace_unavailable(
            "Run workspaces are not available in this fixture.",
        ))
    }
}

fn run() -> RunId {
    RunId::parse(RUN).unwrap()
}

impl Fixture {
    fn new() -> Self {
        let store = Arc::new(MemoryStore::default());
        let runs = Arc::new(FakeRuns {
            projections: Mutex::new(HashMap::from([(
                RunId::parse(RUN).unwrap().to_string(),
                projection(),
            )])),
            after_capture: Mutex::new(AfterCapture::Projection),
        });
        let ports = Arc::new(FixturePorts::default());
        let state = ArtifactState {
            runs: runs.clone(),
            store: store.clone(),
            bases: ports.clone(),
            final_diffs: ports.clone(),
            workspaces: ports.clone(),
            files_in_flight: files::FilesInFlight::default(),
        };
        Self {
            app: routes(state),
            store,
            runs,
            ports,
        }
    }

    async fn request(&self, method: Method, uri: &str, auth: Option<&str>, body: Body) -> Response {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(uri);
        if let Some(auth) = auth {
            let project = if auth == "foreign" {
                OTHER_PROJECT
            } else {
                PROJECT
            };
            let kind = match auth {
                "worker" => PrincipalKind::Worker {
                    credential_id: Uuid::from_u128(10),
                    run_id: run().uuid(),
                },
                "other-worker" => PrincipalKind::Worker {
                    credential_id: Uuid::from_u128(11),
                    run_id: RunId::parse(OTHER_RUN).unwrap().uuid(),
                },
                _ => PrincipalKind::Token {
                    credential_id: Uuid::from_u128(12),
                },
            };
            let principal = ApiPrincipal::new(ORG, "user", vec![project.0], Some(project.0), kind);
            request = request
                .extension(principal)
                .extension(ProjectScope::new(ORG, project.0));
        }
        self.app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    fn put_historical(&self, stage: &str, retry: u32, path: &str, bytes: &[u8]) {
        let run = storage_key(&caller(), RunId::parse(RUN).unwrap());
        self.store.historical.lock().unwrap().insert(
            (run, stage.to_string(), retry, path.to_string()),
            bytes.to_vec(),
        );
    }
}

fn projection() -> RunProjection {
    RunProjection {
        stages: vec![
            StageId::parse("verify@1").unwrap(),
            StageId::parse("verify@2").unwrap(),
        ],
        boundary_nodes: vec!["start".to_string(), "exit".to_string()],
        captures: vec![],
        archived: false,
    }
}

async fn body_bytes(response: Response) -> (StatusCode, HeaderMap, Vec<u8>) {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, bytes)
}

async fn body_json(response: Response) -> (StatusCode, Value) {
    let (status, _, bytes) = body_bytes(response).await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn assert_error(body: &Value, status: &str, detail: &str) {
    assert_eq!(body["errors"][0]["status"], status);
    assert_eq!(body["errors"][0]["detail"], detail);
}

#[tokio::test]
async fn capture_upload_is_idempotent_content_only_and_digest_checked() {
    let fixture = Fixture::new();
    let uri = format!("/runs/{RUN}/artifacts/content/{HELLO_HASH}");
    for _ in 0..2 {
        let response = fixture
            .request(Method::PUT, &uri, Some("worker"), Body::from("hello"))
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    assert_eq!(fixture.store.blobs.lock().unwrap().len(), 0);
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/artifacts"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(
        body_json(response).await,
        (StatusCode::OK, json!({"data": []}))
    );
    let response = fixture
        .request(Method::PUT, &uri, Some("worker"), Body::from("mismatch"))
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error(&body, "400", "Artifact content does not match its digest.");
    assert_eq!(
        fixture
            .store
            .read_capture(&caller(), RunId::parse(RUN).unwrap(), HELLO_HASH)
            .await
            .unwrap()
            .unwrap(),
        b"hello"
    );
}

#[tokio::test]
async fn capture_upload_enforces_auth_archive_limits_and_deleted_run_cleanup() {
    let fixture = Fixture::new();
    let uri = format!("/runs/{RUN}/artifacts/content/{HELLO_HASH}");
    for (auth, expected) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some("user"), StatusCode::FORBIDDEN),
        (Some("other-worker"), StatusCode::FORBIDDEN),
    ] {
        let response = fixture
            .request(Method::PUT, &uri, auth, Body::from("hello"))
            .await;
        assert_eq!(response.status(), expected);
    }
    fixture
        .runs
        .projections
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .archived = true;
    let response = fixture
        .request(Method::PUT, &uri, Some("worker"), Body::from("hello"))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    fixture
        .runs
        .projections
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .archived = false;
    let chunks = futures_util::stream::iter([
        Ok::<_, io::Error>(Bytes::from(vec![0; ARTIFACT_MAX_FILE_BYTES])),
        Ok(Bytes::from_static(b"x")),
    ]);
    let response = fixture
        .request(Method::PUT, &uri, Some("worker"), Body::from_stream(chunks))
        .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let broken = futures_util::stream::iter([
        Ok(Bytes::from_static(b"hello")),
        Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated")),
    ]);
    let response = fixture
        .request(Method::PUT, &uri, Some("worker"), Body::from_stream(broken))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    *fixture.runs.after_capture.lock().unwrap() = AfterCapture::Missing;
    let response = fixture
        .request(Method::PUT, &uri, Some("worker"), Body::from("hello"))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        fixture
            .store
            .read_capture(&caller(), RunId::parse(RUN).unwrap(), HELLO_HASH)
            .await
            .unwrap()
            .is_none()
    );
    *fixture.runs.after_capture.lock().unwrap() = AfterCapture::Failure;
    let response = fixture
        .request(Method::PUT, &uri, Some("worker"), Body::from("hello"))
        .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        fixture
            .store
            .read_capture(&caller(), RunId::parse(RUN).unwrap(), HELLO_HASH)
            .await
            .unwrap()
            .as_deref(),
        Some(b"hello".as_slice())
    );
}

#[tokio::test]
async fn blob_round_trip_accepts_uppercase_hash_and_validates_input() {
    let fixture = Fixture::new();
    let response = fixture
        .request(
            Method::POST,
            &format!("/runs/{RUN}/blobs"),
            Some("user"),
            Body::from("hello"),
        )
        .await;
    assert_eq!(
        body_json(response).await,
        (StatusCode::OK, json!({"hash": HELLO_HASH}))
    );
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/blobs/{}", HELLO_HASH.to_uppercase()),
            Some("worker"),
            Body::empty(),
        )
        .await;
    let (status, headers, bytes) = body_bytes(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        format!("attachment; filename=\"{HELLO_HASH}\"")
    );
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(bytes, b"hello");
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/blobs/not-a-hash"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/blobs/{}", "0".repeat(64)),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_error(&body, "404", "Blob not found.");
    let response = fixture
        .request(
            Method::POST,
            &format!("/runs/{RUN}/blobs"),
            Some("user"),
            Body::from(vec![0; BLOB_MAX_BODY_BYTES + 1]),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_error(&body, "413", "Request body too large");
}

#[tokio::test]
async fn listings_merge_sources_with_projection_precedence_and_stage_filter() {
    let fixture = Fixture::new();
    let hash = fixture
        .store
        .write_blob(&caller(), run(), b"projection")
        .await
        .unwrap();
    fixture
        .runs
        .projections
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .captures
        .push(Capture {
            stage_id: StageId::parse("verify@1").unwrap(),
            retry: 1,
            relative_path: "same.bin".to_string(),
            hash,
            size: 10,
            source: CaptureSource::Blob,
        });
    fixture.put_historical("verify@1", 1, "same.bin", b"shadow");
    fixture.put_historical("verify@1", 1, "legacy.bin", b"legacy");
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/artifacts"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().unwrap().len(), 2);
    assert_eq!(body["data"][0]["relative_path"], "legacy.bin");
    assert_eq!(body["data"][1]["size"], 10);
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/stages/verify@1/artifacts"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (_, body) = body_json(response).await;
    assert_eq!(body["data"].as_array().unwrap().len(), 2);
    assert_eq!(body["data"][0]["filename"], "legacy.bin");
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/stages/nope@9/artifacts"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(
        body_json(response).await,
        (StatusCode::OK, json!({"data": []}))
    );
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{OTHER_RUN}/artifacts"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stage_download_validates_paths_and_uses_capture_source() {
    let fixture = Fixture::new();
    let hash = fixture
        .store
        .write_blob(&caller(), run(), b"capture")
        .await
        .unwrap();
    fixture
        .runs
        .projections
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .captures
        .push(Capture {
            stage_id: StageId::parse("verify@1").unwrap(),
            retry: 1,
            relative_path: "src/lib.rs".to_string(),
            hash,
            size: 7,
            source: CaptureSource::Blob,
        });
    fixture
        .runs
        .projections
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .captures
        .push(Capture {
            stage_id: StageId::parse("verify@1").unwrap(),
            retry: 1,
            relative_path: "src/lib\".rs".to_string(),
            hash: fixture
                .store
                .write_blob(&caller(), run(), b"quoted")
                .await
                .unwrap(),
            size: 6,
            source: CaptureSource::Blob,
        });
    fixture.put_historical("verify@1", 1, "src/lib.rs", b"shadow");
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/stages/verify@1/artifacts/download?filename=src/lib.rs&retry=1"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, headers, bytes) = body_bytes(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"capture");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"lib.rs\""
    );
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    let response = fixture
        .request(
            Method::GET,
            &format!(
                "/runs/{RUN}/stages/verify@1/artifacts/download?filename=src/lib%22.rs&retry=1"
            ),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, headers, bytes) = body_bytes(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"quoted");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"lib_.rs\""
    );
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    let response = fixture
        .request(
            Method::GET,
            &format!(
                "/runs/{RUN}/stages/verify@1/artifacts/download?filename=../etc/passwd&retry=1"
            ),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error(
        &body,
        "400",
        "filename must be a relative path without '.' or '..' segments",
    );
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/stages/verify@1/artifacts/download?filename=src/lib.rs"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn archive_selects_latest_safe_path_and_skips_vanished_entries() {
    let fixture = Fixture::new();
    fixture.put_historical("verify@1", 1, "same.bin", b"old");
    fixture.put_historical("verify@2", 1, "same.bin", b"new");
    fixture.put_historical("verify@2", 1, "../escape", b"unsafe");
    fixture.put_historical("start@1", 1, "boundary.bin", b"boundary");
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/artifacts/download"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        format!("attachment; filename=\"run-api-artifacts-{}.zip\"", RUN)
    );
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let archive = ZipFileReader::new(bytes.to_vec()).await.unwrap();
    let entries = archive.file().entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].filename().as_str().unwrap(), "same.bin");
    let mut output = Vec::new();
    let mut reader = archive.reader_without_entry(0).await.unwrap();
    reader.read_to_end(&mut output).await.unwrap();
    assert_eq!(output, b"new");
}

#[tokio::test]
async fn archive_listing_failure_is_visible_and_reads_allow_archived_runs() {
    let fixture = Fixture::new();
    *fixture.store.fail_listing.lock().unwrap() = true;
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/artifacts/download"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_error(&body, "500", "Artifact archive could not be prepared.");
    *fixture.store.fail_listing.lock().unwrap() = false;
    fixture
        .store
        .write_blob(&caller(), run(), b"hello")
        .await
        .unwrap();
    fixture
        .runs
        .projections
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .archived = true;
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/blobs/{HELLO_HASH}"),
            Some("user"),
            Body::empty(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn foreign_project_cannot_read_or_write_artifacts() {
    let fixture = Fixture::new();
    fixture
        .store
        .write_blob(&caller(), run(), b"hello")
        .await
        .unwrap();
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/blobs/{HELLO_HASH}"),
            Some("foreign"),
            Body::empty(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = fixture
        .request(
            Method::POST,
            &format!("/runs/{RUN}/blobs"),
            Some("foreign"),
            Body::from("hello"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stored_final_patch_serves_all_files_with_lossy_non_utf8_content() {
    let fixture = Fixture::new();
    *fixture.ports.base.lock().unwrap() = Some(BaseCommit::Captured("a".repeat(40)));
    let mut patch = b"diff --git a/first.txt b/first.txt\nindex 1111111..2222222 100644\n--- a/first.txt\n+++ b/first.txt\n@@ -1 +1 @@\n-first\n+changed\n".to_vec();
    patch.extend_from_slice(b"diff --git a/second.txt b/second.txt\nindex 3333333..4444444 100644\n--- a/second.txt\n+++ b/second.txt\n@@ -1 +1 @@\n-second\n+caf");
    patch.push(0xe9);
    patch.extend_from_slice(b"\n");
    let hash = fixture
        .store
        .write_blob(&caller(), run(), &patch)
        .await
        .unwrap();
    *fixture.ports.final_diff.lock().unwrap() = Some(FinalDiffResult::Captured(FinalDiff {
        patch: StoredPatch::Blob(hash),
        final_sha: Some("b".repeat(40)),
        concluded_at: jiff::Timestamp::now(),
        truncated: false,
        patch_cut: Some(false),
        content_unavailable: Some(false),
        ignored_content_present: Some(false),
    }));
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/files"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().unwrap().len(), 2);
    assert_eq!(body["data"][0]["new_file"]["name"], "first.txt");
    assert_eq!(body["data"][1]["new_file"]["name"], "second.txt");
    assert!(
        body["data"][1]["unified_patch"]
            .as_str()
            .unwrap()
            .contains("caf\u{fffd}")
    );
    assert_eq!(body["meta"]["source"], "final_patch");
    assert_eq!(body["meta"]["degraded"], true);
    assert_eq!(body["meta"]["degraded_reason"], "sandbox_gone");
    assert_eq!(body["meta"]["total_changed"], 2);
    assert_eq!(body["meta"]["truncated"], false);
}

#[tokio::test]
async fn stored_final_patch_reports_a_truncated_capture() {
    let fixture = Fixture::new();
    *fixture.ports.base.lock().unwrap() = Some(BaseCommit::Captured("a".repeat(40)));
    let patch = b"diff --git a/first.txt b/first.txt\nindex 1111111..2222222 100644\n--- a/first.txt\n+++ b/first.txt\n@@ -1 +1 @@\n-first\n+changed\n".to_vec();
    let hash = fixture
        .store
        .write_blob(&caller(), run(), &patch)
        .await
        .unwrap();
    *fixture.ports.final_diff.lock().unwrap() = Some(FinalDiffResult::Captured(FinalDiff {
        patch: StoredPatch::Blob(hash),
        final_sha: Some("b".repeat(40)),
        concluded_at: jiff::Timestamp::now(),
        truncated: true,
        patch_cut: Some(false),
        content_unavailable: Some(true),
        ignored_content_present: None,
    }));
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/files"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["meta"]["truncated"], true);
    assert_eq!(body["meta"]["source"], "final_patch");
    assert!(body["data"][0].get("truncated").is_none());
}

#[tokio::test]
async fn a_patch_cut_at_the_capture_budget_marks_the_last_file() {
    let fixture = Fixture::new();
    *fixture.ports.base.lock().unwrap() = Some(BaseCommit::Captured("a".repeat(40)));
    let header = b"diff --git a/first.txt b/first.txt\nindex 1111111..2222222 100644\n--- a/first.txt\n+++ b/first.txt\n@@ -1 +1 @@\n-first\n+changed\n";
    let budget = scarlett_runtime::safe_git::run_api_limits().patch_bytes;
    assert!(header.len() < budget);
    let mut patch = header.to_vec();
    patch.extend_from_slice(&vec![b'x'; budget - header.len()]);
    let hash = fixture
        .store
        .write_blob(&caller(), run(), &patch)
        .await
        .unwrap();
    *fixture.ports.final_diff.lock().unwrap() = Some(FinalDiffResult::Captured(FinalDiff {
        patch: StoredPatch::Blob(hash),
        final_sha: Some("b".repeat(40)),
        concluded_at: jiff::Timestamp::now(),
        truncated: true,
        patch_cut: Some(true),
        content_unavailable: Some(false),
        ignored_content_present: Some(false),
    }));
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/files"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["truncated"], true);
    assert_eq!(body["data"][0]["truncation_reason"], "budget_exhausted");
    assert!(body["data"][0].get("unified_patch").is_none());
    assert_eq!(body["meta"]["truncated"], true);
    assert_eq!(body["meta"]["source"], "final_patch");
    assert_eq!(body["meta"]["total_changed"], 1);
}

#[tokio::test]
async fn stored_final_patch_reports_ignored_content_without_a_cut() {
    let fixture = Fixture::new();
    *fixture.ports.base.lock().unwrap() = Some(BaseCommit::Captured("a".repeat(40)));
    let patch = b"diff --git a/first.txt b/first.txt\nindex 1111111..2222222 100644\n--- a/first.txt\n+++ b/first.txt\n@@ -1 +1 @@\n-first\n+changed\n".to_vec();
    let hash = fixture
        .store
        .write_blob(&caller(), run(), &patch)
        .await
        .unwrap();
    *fixture.ports.final_diff.lock().unwrap() = Some(FinalDiffResult::Captured(FinalDiff {
        patch: StoredPatch::Blob(hash),
        final_sha: Some("b".repeat(40)),
        concluded_at: jiff::Timestamp::now(),
        truncated: false,
        patch_cut: Some(false),
        content_unavailable: Some(false),
        ignored_content_present: Some(true),
    }));
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/files"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["truncated"], false);
    assert_eq!(body["meta"]["ignored_content_present"], true);
    assert!(body["data"][0].get("truncated").is_none());
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn unavailable_base_and_final_changes_are_typed_conflicts() {
    let fixture = Fixture::new();
    *fixture.ports.base.lock().unwrap() = Some(BaseCommit::Unavailable);
    for path in ["files", "commits"] {
        let response = fixture
            .request(
                Method::GET,
                &format!("/runs/{RUN}/{path}"),
                Some("user"),
                Body::empty(),
            )
            .await;
        let (status, body) = body_json(response).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["errors"][0]["code"], "not_available");
    }
}

#[tokio::test]
async fn pending_capture_and_gone_workspace_answer_not_available() {
    let fixture = Fixture::new();
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/files"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["errors"][0]["code"], "not_available");
    assert_eq!(
        body["errors"][0]["detail"],
        "Run base commit is not captured."
    );
    *fixture.ports.base.lock().unwrap() = Some(BaseCommit::Captured("a".repeat(40)));
    for scope in ["?scope=all", "?scope=committed"] {
        let response = fixture
            .request(
                Method::GET,
                &format!("/runs/{RUN}/files{scope}"),
                Some("user"),
                Body::empty(),
            )
            .await;
        let (status, body) = body_json(response).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["errors"][0]["code"], "not_available");
        assert_eq!(
            body["errors"][0]["detail"],
            "Run final diff is not captured yet."
        );
    }
    *fixture.ports.final_diff.lock().unwrap() = Some(FinalDiffResult::Unavailable);
    let response = fixture
        .request(
            Method::GET,
            &format!("/runs/{RUN}/files"),
            Some("user"),
            Body::empty(),
        )
        .await;
    let (status, body) = body_json(response).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        "Run final diff is not available."
    );
}

#[test]
fn ids_and_paths_are_validated_at_the_boundary() {
    assert!(RunId::parse("bad").is_err());
    assert!(StageId::parse("verify@0").is_err());
    assert!(StageId::parse("verify").is_err());
    assert_eq!(StageId::parse("verify@2").unwrap().node_id(), "verify");
    assert!(validate_relative_path("filename", "a//b").is_err());
    assert!(validate_relative_path("filename", "a\\b").is_err());
    assert_eq!(validate_relative_path("filename", "a/b").unwrap(), "a/b");
}
