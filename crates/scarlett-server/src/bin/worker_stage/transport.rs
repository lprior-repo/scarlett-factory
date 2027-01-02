use std::{fs::File, io::Read, net::IpAddr, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, Uri, header::HOST};
use hyper_util::rt::TokioIo;
use tokio::{net::TcpStream, task::JoinHandle, time::timeout};
use tokio_rustls::rustls::{
    self,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::bytes::Bytes;
use url::Url;

const MAX_TLS_FILE_BYTES: u64 = 1_048_576;
const MAX_ERROR_BODY_BYTES: usize = 4_096;
const MAX_REQUEST_BODY_BYTES: usize = 4_096;
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);

type ConnectionTask =
    hyper::client::conn::http1::Connection<TokioIo<TlsStream<TcpStream>>, Full<Bytes>>;

pub struct Client {
    host: String,
    authority: String,
    port: u16,
    connector: TlsConnector,
}

impl Client {
    pub fn new(origin: &str, ca: &Path, cert: &Path, key: &Path) -> Result<Self> {
        let url = Url::parse(origin).context("parsing gateway HTTPS origin")?;
        ensure!(url.scheme() == "https", "gateway origin must use HTTPS");
        ensure!(
            url.host().is_some(),
            "gateway HTTPS origin must include a host"
        );
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "gateway origin must not contain credentials"
        );
        ensure!(
            url.path().is_empty() || url.path() == "/",
            "gateway origin must not contain a path"
        );
        ensure!(
            url.query().is_none() && url.fragment().is_none(),
            "gateway origin must not contain a query or fragment"
        );
        let host = url
            .host_str()
            .context("gateway HTTPS origin has no host")?
            .to_owned();
        let port = url
            .port_or_known_default()
            .context("gateway HTTPS origin has no port")?;
        let authority = url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
        let roots_bytes = read_bounded(ca).context("reading gateway CA file")?;
        let cert_bytes = read_bounded(cert).context("reading gateway client certificate file")?;
        let key_bytes = read_bounded(key).context("reading gateway client private key file")?;

        let mut roots = rustls::RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(&roots_bytes) {
            roots
                .add(certificate.context("parsing gateway CA certificate")?)
                .context("adding gateway CA certificate")?;
        }
        ensure!(
            !roots.is_empty(),
            "gateway CA file contains no certificates"
        );
        let certificates = CertificateDer::pem_slice_iter(&cert_bytes)
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("parsing gateway client certificate chain")?;
        ensure!(
            !certificates.is_empty(),
            "gateway client certificate file contains no certificates"
        );
        let private_key = PrivateKeyDer::from_pem_slice(&key_bytes)
            .context("parsing gateway client private key")?;
        #[expect(deprecated, reason = "the worker TLS link is built on ring only")]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .context("selecting TLS protocol versions")?
            .with_root_certificates(roots)
            .with_client_auth_cert(certificates, private_key)
            .context("configuring gateway client TLS identity")?;

        Ok(Self {
            host,
            authority,
            port,
            connector: TlsConnector::from(Arc::new(config)),
        })
    }

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        if let Some(body) = body.as_ref() {
            ensure!(
                body.len() <= MAX_REQUEST_BODY_BYTES,
                "gateway request body exceeds its size limit"
            );
            ensure!(method == Method::POST, "gateway request body requires POST");
        }
        timeout(
            REQUEST_DEADLINE,
            self.request_inner(method, path, body.map(Bytes::from), max_bytes),
        )
        .await
        .context("gateway request exceeded its deadline")?
    }

    async fn request_inner(
        &self,
        method: Method,
        path: &str,
        body: Option<Bytes>,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        let uri = checked_uri(path)?;
        let socket = TcpStream::connect((self.host.as_str(), self.port))
            .await
            .context("connecting to gateway")?;
        socket
            .set_nodelay(true)
            .context("configuring gateway socket")?;
        let server_name = match self.host.parse::<IpAddr>() {
            Ok(address) => ServerName::IpAddress(address.into()),
            Err(_) => ServerName::try_from(self.host.clone())
                .context("validating gateway TLS server name")?,
        };
        let tls = self
            .connector
            .connect(server_name, socket)
            .await
            .context("establishing gateway TLS connection")?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .context("starting gateway HTTP/1 connection")?;
        let connection_task = ConnectionTaskGuard::spawn(connection);
        let has_body = body.is_some();
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(HOST, self.authority.as_str())
            .header(hyper::header::CONNECTION, "close");
        if has_body {
            builder = builder.header(hyper::header::CONTENT_TYPE, "application/json");
        }
        let request = builder
            .body(Full::new(body.unwrap_or_default()))
            .context("building gateway request")?;
        let response = sender
            .send_request(request)
            .await
            .context("sending gateway request")?;
        let status = response.status();
        if !status.is_success() {
            let _ = read_body_limited(response.into_body(), MAX_ERROR_BODY_BYTES).await;
            bail!("gateway returned HTTP {status}");
        }
        if has_body {
            ensure!(
                status == hyper::StatusCode::OK,
                "gateway returned unexpected HTTP {status}"
            );
            let content_type = response
                .headers()
                .get(hyper::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .context("gateway response has no valid content type")?;
            ensure!(
                content_type
                    .split(';')
                    .next()
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json")),
                "gateway response is not JSON"
            );
        }
        let response_body = read_body_limited(response.into_body(), max_bytes).await?;
        connection_task.abort();
        Ok(response_body)
    }
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_TLS_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        bytes.len() as u64 <= MAX_TLS_FILE_BYTES,
        "{} exceeds the TLS file size limit",
        path.display()
    );
    Ok(bytes)
}

fn checked_uri(path: &str) -> Result<Uri> {
    ensure!(
        path.starts_with('/') && !path.starts_with("//"),
        "gateway request path must be origin-form"
    );
    ensure!(
        !path
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' '),
        "gateway request path contains invalid characters"
    );
    let uri = path
        .parse::<Uri>()
        .context("parsing gateway request path")?;
    ensure!(
        uri.scheme().is_none() && uri.authority().is_none(),
        "gateway request path must not specify an origin"
    );
    ensure!(
        uri.path().starts_with('/') && !uri.path().starts_with("//"),
        "gateway request path must be origin-form"
    );
    Ok(uri)
}

async fn read_body_limited(mut body: hyper::body::Incoming, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.context("reading gateway response body")?;
        if let Ok(data) = frame.into_data() {
            let next_len = bytes
                .len()
                .checked_add(data.len())
                .context("gateway response length overflow")?;
            ensure!(
                next_len <= limit,
                "gateway response body exceeds its size limit"
            );
            bytes
                .try_reserve(data.len())
                .context("reserving gateway response buffer")?;
            bytes.extend_from_slice(&data);
        }
    }
    Ok(bytes)
}

struct ConnectionTaskGuard(JoinHandle<Result<(), hyper::Error>>);

impl ConnectionTaskGuard {
    fn spawn(connection: ConnectionTask) -> Self {
        Self(scarlett_runtime::background::spawn(connection))
    }

    fn abort(&self) {
        self.0.abort();
    }
}

impl Drop for ConnectionTaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Client, checked_uri};

    #[test]
    fn checked_uri_rejects_absolute_and_network_paths() {
        for path in ["https://other.example/a", "//other.example/a", "relative"] {
            assert!(checked_uri(path).is_err(), "accepted {path:?}");
        }
    }

    #[test]
    fn checked_uri_accepts_gateway_origin_form() {
        let uri =
            checked_uri("/v1/artifacts/abc?generation=3").expect("valid gateway path should parse");
        assert_eq!(uri.path(), "/v1/artifacts/abc");
        assert_eq!(uri.query(), Some("generation=3"));
    }

    #[test]
    fn checked_uri_rejects_control_and_space_characters() {
        for path in ["/artifact\nheader", "/artifact name"] {
            assert!(checked_uri(path).is_err(), "accepted {path:?}");
        }
    }

    #[test]
    fn client_rejects_non_https_and_non_origin_urls_before_reading_tls_files() {
        for origin in [
            "http://gateway.example",
            "https://user@gateway.example",
            "https://gateway.example/path",
            "https://gateway.example?query",
            "https://gateway.example#fragment",
        ] {
            assert!(
                Client::new(
                    origin,
                    Path::new("missing-ca"),
                    Path::new("missing-cert"),
                    Path::new("missing-key")
                )
                .is_err(),
                "accepted {origin:?}"
            );
        }
    }

    #[test]
    fn client_rejects_oversized_tls_files() {
        let directory = tempfile::tempdir().expect("temporary directory should be created");
        let ca = directory.path().join("ca.pem");
        std::fs::write(&ca, vec![b'x'; super::MAX_TLS_FILE_BYTES as usize + 1])
            .expect("test CA should be written");
        let result = Client::new(
            "https://gateway.example",
            &ca,
            Path::new("missing-cert"),
            Path::new("missing-key"),
        );
        assert!(result.is_err(), "accepted an oversized CA file");
    }
}
