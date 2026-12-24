use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::{Ed25519KeyPair, KeyPair};
use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::artifacts::{
    ArtifactStore,
    access::{ArtifactAccessScope, encode_signed_binding, signed_scope_payload},
};
use scarlett_runtime::pg::fleet::{
    PromotionOutcome, ReserveOutcome, ReserveRequest, ensure_fleet_schema_in, promote, reserve,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions};
use std::{
    error::Error,
    fs, io,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    str::FromStr,
    time::Duration,
};
use tempfile::TempDir;
use tokio::time::sleep;
use uuid::Uuid;

#[path = "worker_gateway/renewal.rs"]
mod renewal;
use renewal::{assert_renewal_refused, curl_post_json, run_worker_renew};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const ARTIFACT: &[u8] = b"worker gateway immutable artifact bytes\n";
const OTHER_ARTIFACT: &[u8] = b"different content is not listed\n";
const OTHER_SCOPE_ARTIFACT: &[u8] = b"distinct content authorized only in another scope\n";

struct Database {
    admin: PgConnection,
    pool: PgPool,
    database: String,
}

impl Database {
    async fn create() -> TestResult<Self> {
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB")
            .ok()
            .as_deref()
            != Some("yes")
        {
            return Err(io::Error::other("SCARLETT_PARITY_DISPOSABLE_DB=yes is required").into());
        }
        let url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let admin_options = PgConnectOptions::from_str(&url)?.database("postgres");
        let host = admin_options.get_host();
        if !matches!(host, "localhost" | "127.0.0.1" | "::1") {
            return Err(io::Error::other(
                "SCARLETT_PG_TEST_URL must use a loopback PostgreSQL host",
            )
            .into());
        }
        let mut admin = PgConnection::connect_with(&admin_options).await?;
        let database = format!(
            "worker_gateway_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple()
        );
        sqlx::query(&format!("CREATE DATABASE \"{database}\""))
            .execute(&mut admin)
            .await?;
        let options = admin_options.database(&database);
        let pool = match PgPool::connect_with(options).await {
            Ok(pool) => pool,
            Err(error) => {
                let _ = sqlx::query(&format!(
                    "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
                ))
                .execute(&mut admin)
                .await;
                return Err(error.into());
            }
        };
        let schema_result = ensure_fleet_schema_in(
            &pool,
            "public",
            FleetPolicy::new(8, 99, ResourceBudget::UNLIMITED)?,
        )
        .await;
        if let Err(error) = schema_result {
            pool.close().await;
            let cleanup = sqlx::query(&format!(
                "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
            ))
            .execute(&mut admin)
            .await;
            return match cleanup {
                Ok(_) => Err(error.into()),
                Err(cleanup_error) => Err(io::Error::other(format!(
                    "{error}; database setup cleanup failed: {cleanup_error}"
                ))
                .into()),
            };
        }
        Ok(Self {
            admin,
            pool,
            database,
        })
    }

    async fn cleanup(mut self) -> TestResult {
        self.pool.close().await;
        sqlx::query(&format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.database
        ))
        .execute(&mut self.admin)
        .await?;
        Ok(())
    }
}

struct Gateway {
    child: Child,
    _root: TempDir,
    ca: PathBuf,
    worker_cert: PathBuf,
    worker_key: PathBuf,
    url: String,
}

impl Gateway {
    async fn start(
        database_url: &str,
        manifest: &[u8],
        artifact_root: &Path,
        files: &Certificates,
    ) -> TestResult<Self> {
        let root = TempDir::new()?;
        let manifest_path = root.path().join("manifest.json");
        fs::write(&manifest_path, manifest)?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        drop(listener);
        let child = Command::new(env!("CARGO_BIN_EXE_worker-gateway"))
            .env_clear()
            .env("SCARLETT_GATEWAY_BIND", address.to_string())
            .env("SCARLETT_GATEWAY_CA", &files.ca)
            .env("SCARLETT_GATEWAY_CERT", &files.server_cert)
            .env("SCARLETT_GATEWAY_KEY", &files.server_key)
            .env("SCARLETT_GATEWAY_MANIFEST", manifest_path)
            .env("SCARLETT_GATEWAY_ARTIFACT_ROOT", artifact_root)
            .env("DATABASE_URL", database_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut gateway = Self {
            child,
            _root: root,
            ca: files.ca.clone(),
            worker_cert: files.worker_cert.clone(),
            worker_key: files.worker_key.clone(),
            url: format!("https://{address}"),
        };
        if let Err(error) = gateway.wait_ready().await {
            drop(gateway);
            return Err(error);
        }
        Ok(gateway)
    }

    async fn wait_ready(&mut self) -> TestResult {
        for _ in 0..80 {
            if !self.child.try_wait()?.is_none() {
                return Err(io::Error::other("worker-gateway exited before listening").into());
            }
            let response = curl(
                &self.url,
                "/v1/grant",
                &self.ca,
                Some((&self.worker_cert, &self.worker_key)),
                &[],
            )?;
            if response.status == "200" || response.status == "404" {
                return Ok(());
            }
            sleep(Duration::from_millis(50)).await;
        }
        Err(io::Error::other("worker-gateway did not become ready").into())
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone)]
struct Certificates {
    ca: PathBuf,
    server_cert: PathBuf,
    server_key: PathBuf,
    worker_cert: PathBuf,
    worker_key: PathBuf,
    unlisted_cert: PathBuf,
    unlisted_key: PathBuf,
    untrusted_cert: PathBuf,
    untrusted_key: PathBuf,
    worker_sha256: String,
}

impl Certificates {
    fn generate(dir: &Path) -> TestResult<Self> {
        let ca = dir.join("ca.pem");
        let ca_key = dir.join("ca.key");
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            path(&ca_key),
            "-out",
            path(&ca),
            "-days",
            "1",
            "-subj",
            "/CN=Gateway test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])?;
        let server_cert = sign_certificate(
            dir,
            "server",
            &ca,
            &ca_key,
            "serverAuth",
            Some("IP:127.0.0.1"),
        )?;
        let worker_cert = sign_certificate(dir, "worker", &ca, &ca_key, "clientAuth", None)?;
        let unlisted_cert = sign_certificate(dir, "unlisted", &ca, &ca_key, "clientAuth", None)?;
        let untrusted_ca = dir.join("untrusted-ca.pem");
        let untrusted_ca_key = dir.join("untrusted-ca.key");
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            path(&untrusted_ca_key),
            "-out",
            path(&untrusted_ca),
            "-days",
            "1",
            "-subj",
            "/CN=Untrusted test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])?;
        let untrusted_cert = sign_certificate(
            dir,
            "untrusted",
            &untrusted_ca,
            &untrusted_ca_key,
            "clientAuth",
            None,
        )?;
        let worker_der = dir.join("worker.der");
        openssl(&[
            "x509",
            "-in",
            path(&worker_cert),
            "-outform",
            "DER",
            "-out",
            path(&worker_der),
        ])?;
        let worker_sha256 = hex(&Sha256::digest(fs::read(worker_der)?));
        Ok(Self {
            ca,
            server_cert,
            server_key: dir.join("server.key"),
            worker_cert,
            worker_key: dir.join("worker.key"),
            unlisted_cert,
            unlisted_key: dir.join("unlisted.key"),
            untrusted_cert,
            untrusted_key: dir.join("untrusted.key"),
            worker_sha256,
        })
    }
}

fn sign_certificate(
    dir: &Path,
    name: &str,
    ca: &Path,
    ca_key: &Path,
    usage: &str,
    san: Option<&str>,
) -> TestResult<PathBuf> {
    let key = dir.join(format!("{name}.key"));
    let request = dir.join(format!("{name}.csr"));
    let cert = dir.join(format!("{name}.pem"));
    let extensions = dir.join(format!("{name}.ext"));
    openssl(&[
        "req",
        "-new",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        path(&key),
        "-out",
        path(&request),
        "-subj",
        &format!("/CN={name}"),
    ])?;
    let mut ext = format!(
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage={usage}\n"
    );
    if let Some(san) = san {
        ext.push_str(&format!("subjectAltName={san}\n"));
    }
    fs::write(&extensions, ext)?;
    openssl(&[
        "x509",
        "-req",
        "-in",
        path(&request),
        "-CA",
        path(ca),
        "-CAkey",
        path(ca_key),
        "-CAcreateserial",
        "-out",
        path(&cert),
        "-days",
        "1",
        "-sha256",
        "-extfile",
        path(&extensions),
    ])?;
    Ok(cert)
}

fn openssl(arguments: &[&str]) -> TestResult<Output> {
    let output = Command::new("openssl").args(arguments).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "openssl failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(output)
}

fn path(value: &Path) -> &str {
    value
        .to_str()
        .expect("temporary certificate path is valid UTF-8")
}

struct CurlResponse {
    status: String,
    content_type: String,
    body: Vec<u8>,
    success: bool,
}

fn curl(
    base: &str,
    route: &str,
    ca: &Path,
    identity: Option<(&Path, &Path)>,
    headers: &[(&str, &str)],
) -> TestResult<CurlResponse> {
    let output = tempfile::NamedTempFile::new()?;
    let mut command = Command::new("curl");
    command.args([
        "--silent",
        "--show-error",
        "--noproxy",
        "*",
        "--http1.1",
        "--max-time",
        "5",
        "--cacert",
    ]);
    command.arg(ca);
    if let Some((cert, key)) = identity {
        command.arg("--cert").arg(cert).arg("--key").arg(key);
    }
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    let result = command
        .arg("--output")
        .arg(output.path())
        .arg("--write-out")
        .arg("%{http_code}\\n%{content_type}")
        .arg(format!("{base}{route}"))
        .output()?;
    let response_metadata = String::from_utf8_lossy(&result.stdout);
    let (status, content_type) = response_metadata
        .split_once('\n')
        .ok_or_else(|| io::Error::other("curl omitted HTTP response metadata"))?;
    Ok(CurlResponse {
        status: status.trim().to_owned(),
        content_type: content_type.trim().to_owned(),
        body: fs::read(output.path())?,
        success: result.status.success(),
    })
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[usize::from(byte >> 4)] as char);
        result.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    result
}

fn run_worker_stage(
    gateway: &Gateway,
    files: &Certificates,
    cert: &Path,
    key: &Path,
    worker_id: &str,
    work_id: &str,
    repo_id: &str,
    reservation_id: &str,
    generation: i64,
    digest: &str,
    output: &Path,
) -> TestResult<Output> {
    let generation = generation.to_string();
    Ok(Command::new(env!("CARGO_BIN_EXE_worker-stage"))
        .env_clear()
        .args([
            gateway.url.as_str(),
            path(&files.ca),
            path(cert),
            path(key),
            worker_id,
            work_id,
            repo_id,
            reservation_id,
            &generation,
            digest,
            path(output),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?)
}

#[track_caller]
fn assert_refused(response: CurlResponse) {
    assert!(!response.success, "unexpected successful TLS connection");
    assert_eq!(response.status, "000");
}

#[track_caller]
fn assert_http_refused(response: CurlResponse) {
    assert!(
        response.success,
        "TLS/HTTP request failed before an HTTP refusal"
    );
    assert_eq!(response.status, "404");
}

#[track_caller]
fn assert_http_status(response: CurlResponse, expected: &str) {
    assert!(
        response.success,
        "TLS/HTTP request failed before an HTTP response"
    );
    assert_eq!(response.status, expected);
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes, disposable loopback SCARLETT_PG_TEST_URL, openssl, and curl"]
async fn worker_gateway_requires_verified_identity_and_live_fenced_reservation() -> TestResult {
    let database = Database::create().await?;
    let outcome: TestResult = async {
        let reservation_id = format!("gw-res-{}", Uuid::new_v4().simple());
        let work_id = format!("gw-work-{}", Uuid::new_v4().simple());
        let owner_id = format!("gw-owner-{}", Uuid::new_v4().simple());
        let repo_id = format!("gw-repo-{}", Uuid::new_v4().simple());
        let worker_id = format!("gw-worker-{}", Uuid::new_v4().simple());
        let reservation = match reserve(
            &database.pool,
            "public",
            ReserveRequest {
                reservation_id: &reservation_id,
                work_id: &work_id,
                owner_id: &owner_id,
                repo_id: &repo_id,
                role: "builder",
                provider: "test-provider",
                model: "test-model",
                effort: None,
                model_tier: ModelTier::Auto,
                resources: ResourceCharge::ZERO,
                reserved_slots: 1,
                lease_ms: 600_000,
            },
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            other => return Err(io::Error::other(format!("reservation was not granted: {other:?}")).into()),
        };
        let reservation = match promote(&database.pool, "public", &reservation.fence, &worker_id, "provider-run-gateway").await? {
            PromotionOutcome::Promoted(reservation) => reservation,
            other => return Err(io::Error::other(format!("reservation did not enter running state: {other:?}")).into()),
        };
        let temp = TempDir::new()?;
        let artifact_root = temp.path().join("store");
        let authority = Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid artifact test signing seed"))?;
        let artifact_store = ArtifactStore::initialize_with_trusted_caller_authority(
            &artifact_root,
            authority.public_key().as_ref(),
        )?;
        let artifact_scope = ArtifactAccessScope::new(&owner_id, &repo_id)?;
        let signature = authority.sign(&signed_scope_payload(&artifact_scope));
        let binding = encode_signed_binding(&artifact_scope, signature.as_ref())?;
        let artifact_access = artifact_store.authorize_signed_binding(&binding)?;
        let artifact_digest = artifact_store.put_scoped(&artifact_access, ARTIFACT)?;
        let unlisted_digest = artifact_store.put_scoped(&artifact_access, OTHER_ARTIFACT)?;
        let unrelated_scope = ArtifactAccessScope::new(&owner_id, format!("{repo_id}-other"))?;
        let unrelated_signature = authority.sign(&signed_scope_payload(&unrelated_scope));
        let unrelated_binding = encode_signed_binding(&unrelated_scope, unrelated_signature.as_ref())?;
        let unrelated_access = artifact_store.authorize_signed_binding(&unrelated_binding)?;
        let cross_scope_digest = artifact_store.put_scoped(&unrelated_access, OTHER_SCOPE_ARTIFACT)?;
        assert_ne!(unlisted_digest, cross_scope_digest);
        let mut database_url = url::Url::parse(&std::env::var("SCARLETT_PG_TEST_URL")?)?;
        database_url.set_path(&database.database);
        let database_url = database_url.to_string();
        let files_dir = TempDir::new()?;
        let files = Certificates::generate(files_dir.path())?;
        let unlisted_sha256 = hex(&Sha256::digest({
            let der_file = files_dir.path().join("unlisted.der");
            openssl(&["x509", "-in", path(&files.unlisted_cert), "-outform", "DER", "-out", path(&der_file)])?;
            fs::read(der_file)?
        }));
        let manifest = serde_json::to_vec(&[serde_json::json!({
            "worker_id": worker_id,
            "certificate_sha256": files.worker_sha256,
            "reservation_id": reservation.fence.reservation_id,
            "generation": reservation.fence.generation,
            "owner_id": reservation.fence.owner_id,
            "work_id": reservation.fence.work_id,
            "repo_id": reservation.fence.repo_id,
            "artifacts": [artifact_digest, cross_scope_digest],
            "artifact_binding": STANDARD.encode(&binding),
        })])?;
        let gateway = Gateway::start(&database_url, &manifest, &artifact_root, &files).await?;
        let identity = Some((files.worker_cert.as_path(), files.worker_key.as_path()));
        let opt_out_request = serde_json::to_vec(&serde_json::json!({
            "worker_id": worker_id,
            "work_id": work_id,
            "repo_id": repo_id,
            "reservation_id": reservation_id,
            "generation": reservation.fence.generation,
            "provider_run_id": "provider-run-gateway",
        }))?;
        assert_http_refused(curl_post_json(
            &gateway.url,
            "/v1/lease/renew",
            &files.ca,
            identity,
            &opt_out_request,
        )?);
        assert_renewal_refused(run_worker_renew(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            "provider-run-gateway",
        )?);
        let opt_out_expiry: i64 = sqlx::query_scalar(
            "SELECT lease_expires_at_ms FROM public.scarlett_fleet_reservations WHERE reservation_id = $1",
        )
        .bind(&reservation_id)
        .fetch_one(&database.pool)
        .await?;
        assert_eq!(opt_out_expiry, reservation.lease_expires_at_ms);

        let grant = curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?;
        assert_eq!(grant.status, "200");
        let grant: Value = serde_json::from_slice(&grant.body)?;
        assert_eq!(grant["worker_id"], worker_id.as_str());
        assert_eq!(grant["work_id"], work_id.as_str());
        assert_eq!(grant["repo_id"], repo_id.as_str());
        assert_eq!(grant["reservation_id"], reservation.fence.reservation_id.as_str());
        assert_eq!(grant["generation"], reservation.fence.generation);
        assert_eq!(grant["artifacts"], serde_json::json!([artifact_digest, cross_scope_digest]));
        assert_ne!(unlisted_digest, cross_scope_digest);
        assert_eq!(grant.as_object().map(|fields| fields.len()), Some(7));
        let lease_expires_at_ms = grant["lease_expires_at_ms"].as_i64().ok_or_else(|| io::Error::other("grant omitted lease expiry"))?;
        let database_now_ms: i64 = sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(&database.pool)
            .await?;
        assert!(lease_expires_at_ms > database_now_ms);

        let artifact = curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?;
        assert_eq!(artifact.status, "200");
        assert_eq!(artifact.body, ARTIFACT);
        let stage_root = TempDir::new()?;
        let staged_path = stage_root.path().join("verified-artifact.bin");
        let staged = run_worker_stage(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            &artifact_digest,
            &staged_path,
        )?;
        assert!(staged.status.success(), "worker-stage failed: {}", String::from_utf8_lossy(&staged.stderr));
        assert_eq!(fs::read(&staged_path)?, ARTIFACT);

        let renewal_context = renewal::exercise(
            &database,
            &database_url,
            &manifest,
            &artifact_root,
            &files,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation_id,
            reservation.fence.generation,
        )
        .await?;

        let clobber_path = stage_root.path().join("existing.bin");
        fs::write(&clobber_path, b"keep existing bytes")?;
        let clobber = run_worker_stage(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            &artifact_digest,
            &clobber_path,
        )?;
        assert!(!clobber.status.success());
        assert_eq!(fs::read(&clobber_path)?, b"keep existing bytes");

        let wrong_identity = run_worker_stage(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            "wrong-worker",
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            &artifact_digest,
            &stage_root.path().join("wrong-identity.bin"),
        )?;
        assert!(!wrong_identity.status.success());
        assert!(!stage_root.path().join("wrong-identity.bin").exists());
        let wrong_generation = run_worker_stage(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation + 1,
            &artifact_digest,
            &stage_root.path().join("wrong-generation.bin"),
        )?;
        assert!(!wrong_generation.status.success());
        assert!(!stage_root.path().join("wrong-generation.bin").exists());
        let unlisted_artifact = run_worker_stage(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            &unlisted_digest,
            &stage_root.path().join("unlisted.bin"),
        )?;
        assert!(!unlisted_artifact.status.success());
        assert!(!stage_root.path().join("unlisted.bin").exists());
        let wrong_certificate = run_worker_stage(
            &gateway,
            &files,
            &files.unlisted_cert,
            &files.unlisted_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            &artifact_digest,
            &stage_root.path().join("wrong-certificate.bin"),
        )?;
        assert!(!wrong_certificate.status.success());
        assert!(!stage_root.path().join("wrong-certificate.bin").exists());
        let index_path = artifact_root.join("indexes").join(&artifact_digest[..2]).join(format!("{artifact_digest}.rkyv"));
        let object_path = artifact_root.join("objects").join(&artifact_digest[..2]).join(&artifact_digest);
        fs::remove_file(&index_path)?;
        assert_eq!(fs::read(&object_path)?, ARTIFACT);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?);
        assert_eq!(artifact_store.put_scoped(&artifact_access, ARTIFACT)?, artifact_digest);
        let missing_index_repaired = curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?;
        assert_eq!(missing_index_repaired.status, "200");
        assert_eq!(missing_index_repaired.body, ARTIFACT);
        assert_eq!(fs::read(&object_path)?, ARTIFACT);
        fs::write(&index_path, b"corrupted artifact index")?;
        assert_eq!(fs::read(&object_path)?, ARTIFACT);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?);
        assert_eq!(artifact_store.put_scoped(&artifact_access, ARTIFACT)?, artifact_digest);
        let corrupted_index_repaired = curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?;
        assert_eq!(corrupted_index_repaired.status, "200");
        assert_eq!(corrupted_index_repaired.body, ARTIFACT);
        assert_refused(curl(&gateway.url, "/v1/grant", &files.ca, None, &[("X-Client-Cert-Sha256", &files.worker_sha256)])?);
        assert_refused(curl(&gateway.url, "/v1/grant", &files.ca, None, &[])?);
        assert_refused(curl(&gateway.url, "/v1/artifacts/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", &files.ca, None, &[])?);
        assert_refused(curl(&gateway.url, "/v1/grant", &files.ca, Some((files.untrusted_cert.as_path(), files.untrusted_key.as_path())), &[])?);
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, Some((files.unlisted_cert.as_path(), files.unlisted_key.as_path())), &[("X-Client-Cert-Sha256", &unlisted_sha256)])?);
        let forged = curl(&gateway.url, "/v1/grant", &files.ca, identity, &[("X-Client-Cert-Sha256", &"0".repeat(64))])?;
        assert_eq!(forged.status, "200");
        let forged: Value = serde_json::from_slice(&forged.body)?;
        assert_eq!(forged["worker_id"], worker_id.as_str());
        assert_eq!(forged, grant);
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, Some((files.unlisted_cert.as_path(), files.unlisted_key.as_path())), &[("X-Client-Cert-Sha256", &files.worker_sha256)])?);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{unlisted_digest}"), &files.ca, identity, &[])?);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{cross_scope_digest}"), &files.ca, identity, &[])?);

        let object_path = artifact_root.join("objects").join(&artifact_digest[..2]).join(&artifact_digest);
        fs::write(&object_path, b"tampered bytes")?;
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?);
        fs::write(&object_path, ARTIFACT)?;
        assert_eq!(artifact_store.put_scoped(&artifact_access, ARTIFACT)?, artifact_digest);
        assert_eq!(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?.body, ARTIFACT);

        sqlx::query("UPDATE public.scarlett_fleet_reservations SET owner_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(format!("{owner_id}-changed")).execute(&database.pool).await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET owner_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(&owner_id).execute(&database.pool).await?;
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET work_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(format!("{work_id}-changed")).execute(&database.pool).await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET work_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(&work_id).execute(&database.pool).await?;
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET repo_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(format!("{repo_id}-changed")).execute(&database.pool).await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET repo_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(&repo_id).execute(&database.pool).await?;
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET worker_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(format!("{worker_id}-changed")).execute(&database.pool).await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET worker_id = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(&worker_id).execute(&database.pool).await?;

        sqlx::query("UPDATE public.scarlett_fleet_reservations SET generation = generation + 1 WHERE reservation_id = $1")
            .bind(&reservation_id).execute(&database.pool).await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?);
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET generation = $2 WHERE reservation_id = $1")
            .bind(&reservation_id).bind(reservation.fence.generation).execute(&database.pool).await?;
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = 0 WHERE reservation_id = $1")
            .bind(&reservation_id).execute(&database.pool).await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?);

        sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms = $2 WHERE reservation_id = $1")
            .bind(&reservation_id)
            .bind(reservation.lease_expires_at_ms)
            .execute(&database.pool)
            .await?;
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET status = 'reserved' WHERE reservation_id = $1")
            .bind(&reservation_id)
            .execute(&database.pool)
            .await?;
        assert_http_refused(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?);
        assert_http_refused(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?);
        let revoked_grant = run_worker_stage(
            &gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation.fence.reservation_id,
            reservation.fence.generation,
            &artifact_digest,
            &stage_root.path().join("revoked-grant.bin"),
        )?;
        assert!(!revoked_grant.status.success());
        assert!(!stage_root.path().join("revoked-grant.bin").exists());
        sqlx::query("UPDATE public.scarlett_fleet_reservations SET status = 'running' WHERE reservation_id = $1")
            .bind(&reservation_id)
            .execute(&database.pool)
            .await?;

        sqlx::query("ALTER TABLE public.scarlett_fleet_reservations RENAME TO scarlett_fleet_reservations_query_failure")
            .execute(&database.pool)
            .await?;
        sqlx::query("DROP TABLE public.scarlett_fleet_reservations_query_failure")
            .execute(&database.pool)
            .await?;
        assert_http_status(curl(&gateway.url, "/v1/grant", &files.ca, identity, &[])?, "503");
        assert_http_status(curl(&gateway.url, &format!("/v1/artifacts/{artifact_digest}"), &files.ca, identity, &[])?, "503");
        let renewal_identity = Some((files.worker_cert.as_path(), files.worker_key.as_path()));
        assert_http_status(curl_post_json(
            &renewal_context.gateway.url,
            "/v1/lease/renew",
            &files.ca,
            renewal_identity,
            &renewal_context.valid_request,
        )?, "503");
        assert_renewal_refused(run_worker_renew(
            &renewal_context.gateway,
            &files,
            &files.worker_cert,
            &files.worker_key,
            &worker_id,
            &work_id,
            &repo_id,
            &reservation_id,
            reservation.fence.generation,
            "provider-run-gateway",
        )?);
        Ok(())
    }
    .await;
    let cleanup = database.cleanup().await;
    match (outcome, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup_error)) => Err(io::Error::other(format!(
            "{error}; database cleanup failed: {cleanup_error}"
        ))
        .into()),
    }
}
