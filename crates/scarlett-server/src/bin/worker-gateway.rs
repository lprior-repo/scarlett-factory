#[path = "worker_gateway/access.rs"]
mod access;

use std::{
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use axum::Router;
use http_body_util::Limited;
use hyper::server::conn::http1;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use sha2::{Digest, Sha256};
use tokio::{
    fs,
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};
use tokio_util::sync::CancellationToken;
use tower::Service;

const MAX_CONNECTIONS: usize = 128;
// Accepting fails while file descriptors are exhausted; wait for connections to close.
const ACCEPT_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_CONFIG_BYTES: u64 = 1_048_576;
const MAX_REQUEST_BODY_BYTES: usize = 1_048_576;
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(10);
const DATABASE_CONNECTIONS: u32 = 16;

#[derive(Clone)]
struct RequestService {
    router: Router,
    certificate_sha256: String,
}

impl Service<hyper::Request<hyper::body::Incoming>> for RequestService {
    type Response = axum::response::Response;
    type Error = std::convert::Infallible;
    type Future =
        std::pin::Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(
        &mut self,
        _context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: hyper::Request<hyper::body::Incoming>) -> Self::Future {
        let mut router = self.router.clone();
        let certificate_sha256 = self.certificate_sha256.clone();
        Box::pin(async move {
            let (mut parts, body) = request.into_parts();
            parts.extensions.insert(certificate_sha256);
            let request = axum::http::Request::from_parts(
                parts,
                axum::body::Body::new(Limited::new(body, MAX_REQUEST_BODY_BYTES)),
            );
            let result = timeout(REQUEST_DEADLINE, async move {
                Service::<axum::http::Request<axum::body::Body>>::call(&mut router, request).await
            })
            .await;
            match result {
                Ok(Ok(response)) => Ok(response),
                Ok(Err(never)) => match never {},
                Err(_) => {
                    let mut response = axum::http::Response::new(axum::body::Body::empty());
                    *response.status_mut() = axum::http::StatusCode::GATEWAY_TIMEOUT;
                    Ok(response)
                }
            }
        })
    }
}

async fn read_bounded_file(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path)
        .await
        .with_context(|| format!("reading metadata for {}", path.display()))?;
    ensure!(
        metadata.is_file(),
        "{} is not a regular file",
        path.display()
    );
    ensure!(
        metadata.len() <= MAX_CONFIG_BYTES,
        "{} exceeds the configuration size limit",
        path.display()
    );
    let file = fs::File::open(path)
        .await
        .with_context(|| format!("opening {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        bytes.len() as u64 <= MAX_CONFIG_BYTES,
        "{} exceeds the configuration size limit",
        path.display()
    );
    Ok(bytes)
}

fn required_path(name: &str) -> Result<PathBuf> {
    let value = std::env::var_os(name).with_context(|| format!("{name} is required"))?;
    ensure!(!value.is_empty(), "{name} must not be empty");
    Ok(PathBuf::from(value))
}

fn tls_acceptor(
    roots: rustls::RootCertStore,
    certificates: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<TlsAcceptor> {
    ensure!(
        !roots.is_empty(),
        "gateway CA file contains no certificates"
    );
    #[expect(deprecated, reason = "the worker TLS link is built on ring only")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::clone(&provider),
    )
    .build()
    .context("building mandatory client certificate verifier")?;
    let builder = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("selecting TLS protocol versions")?;
    let config = builder
        .with_client_cert_verifier(verifier)
        .with_single_cert(certificates, key)
        .context("configuring gateway TLS identity")?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

fn peer_fingerprint(certificates: Option<&[CertificateDer<'_>]>) -> Result<String> {
    let leaf = certificates
        .and_then(|certificates| certificates.first())
        .context("TLS connection has no verified client leaf certificate")?;
    let digest = Sha256::digest(leaf.as_ref());
    let mut fingerprint = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        write!(&mut fingerprint, "{byte:02x}")
            .context("formatting client certificate fingerprint")?;
    }
    Ok(fingerprint)
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .context("registering gateway termination signal")?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("waiting for gateway interrupt signal"),
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .context("waiting for gateway interrupt signal")
    }
}

async fn serve_connection(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    router: Router,
    shutdown: CancellationToken,
) -> Result<()> {
    let tls = timeout(HANDSHAKE_DEADLINE, acceptor.accept(stream))
        .await
        .context("TLS handshake exceeded deadline")?
        .context("client TLS authentication failed")?;
    let fingerprint = peer_fingerprint(tls.get_ref().1.peer_certificates())?;
    let service = TowerToHyperService::new(RequestService {
        router,
        certificate_sha256: fingerprint,
    });
    let mut builder = http1::Builder::new();
    builder.keep_alive(false);
    builder.max_buf_size(16 * 1024);
    let mut connection = Box::pin(builder.serve_connection(TokioIo::new(tls), service));
    let request_deadline = tokio::time::sleep(REQUEST_DEADLINE);
    tokio::pin!(request_deadline);
    let deadline_elapsed = tokio::select! {
        result = &mut connection => return result.context("serving gateway HTTP connection"),
        _ = shutdown.cancelled() => false,
        _ = &mut request_deadline => true,
    };
    connection.as_mut().graceful_shutdown();
    match timeout(SHUTDOWN_DEADLINE, &mut connection).await {
        Ok(result) => result.context("draining gateway HTTP connection"),
        Err(_) if deadline_elapsed => bail!("gateway request exceeded deadline"),
        Err(_) => Ok(()),
    }
}

fn remote_artifacts() -> Result<Option<Arc<scarlett_runtime::artifacts::s3::S3Artifacts>>> {
    use scarlett_runtime::artifacts::s3::{AwsCredentials, S3Artifacts};
    let variable = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    let (Some(bucket), Some(region)) = (
        variable("SCARLETT_ARTIFACT_S3_BUCKET"),
        variable("SCARLETT_ARTIFACT_S3_REGION"),
    ) else {
        return Ok(None);
    };
    let credentials = AwsCredentials {
        access_key_id: variable("AWS_ACCESS_KEY_ID")
            .context("AWS_ACCESS_KEY_ID is required for S3 artifact storage")?,
        secret_access_key: variable("AWS_SECRET_ACCESS_KEY")
            .context("AWS_SECRET_ACCESS_KEY is required for S3 artifact storage")?,
        session_token: variable("AWS_SESSION_TOKEN"),
    };
    let store = S3Artifacts::new(
        rig_reqwest::reqwest::Client::new(),
        variable("SCARLETT_ARTIFACT_S3_ENDPOINT"),
        bucket,
        region,
        credentials,
    )
    .context("configuring S3 artifact storage")?;
    Ok(Some(Arc::new(store)))
}

async fn run() -> Result<()> {
    let bind: SocketAddr = std::env::var("SCARLETT_GATEWAY_BIND")
        .context("SCARLETT_GATEWAY_BIND is required")?
        .parse()
        .context("parsing SCARLETT_GATEWAY_BIND")?;
    let ca_path = required_path("SCARLETT_GATEWAY_CA")?;
    let cert_path = required_path("SCARLETT_GATEWAY_CERT")?;
    let key_path = required_path("SCARLETT_GATEWAY_KEY")?;
    let manifest_path = required_path("SCARLETT_GATEWAY_MANIFEST")?;
    let artifact_root = required_path("SCARLETT_GATEWAY_ARTIFACT_ROOT")?;
    let database_url = std::env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    let manifest = read_bounded_file(&manifest_path).await?;
    let ca_bytes = read_bounded_file(&ca_path).await?;
    let cert_bytes = read_bounded_file(&cert_path).await?;
    let key_bytes = read_bounded_file(&key_path).await?;
    let mut roots = rustls::RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&ca_bytes) {
        roots
            .add(certificate.context("parsing gateway CA certificate")?)
            .context("adding gateway CA certificate")?;
    }
    let certificates = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("parsing gateway certificate chain")?;
    let key = PrivateKeyDer::from_pem_slice(&key_bytes).context("parsing gateway private key")?;
    let acceptor = tls_acceptor(roots, certificates, key)?;
    let options = scarlett_runtime::pg::native_database::connect_options(&database_url)
        .context("reading gateway database URL")?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(DATABASE_CONNECTIONS)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .context("connecting gateway database")?;
    let remote = remote_artifacts()?;
    let router = access::router_with_remote(pool, &manifest, artifact_root, remote)?;
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding gateway listener at {bind}"))?;
    let semaphore = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let shutdown = CancellationToken::new();
    let mut connections = JoinSet::new();
    let shutdown_signal = shutdown_signal();
    tokio::pin!(shutdown_signal);
    loop {
        tokio::select! {
            signal = &mut shutdown_signal => {
                if signal.is_err() {
                    tracing::warn!("gateway shutdown signal failed; stopping listener");
                }
                break;
            }
            accepted = listener.accept() => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    Err(error) => {
                        tracing::warn!(error = %error, "could not accept gateway connection");
                        tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
                        continue;
                    }
                };
                let permit = match Arc::clone(&semaphore).try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        drop(stream);
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let router = router.clone();
                let shutdown = shutdown.clone();
                connections.spawn(async move {
                    let _permit = permit;
                    serve_connection(stream, acceptor, router, shutdown).await
                });
            }
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(error = %error, "gateway connection ended with an error"),
                    Err(error) => tracing::warn!(error = %error, "gateway connection task failed"),
                }
            }
        }
    }
    shutdown.cancel();
    drop(listener);
    if timeout(SHUTDOWN_DEADLINE, async {
        while connections.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    run().await
}
