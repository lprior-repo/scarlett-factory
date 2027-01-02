//! Bounded, content-addressed artifact objects in an S3-compatible bucket.
//!
//! Keys follow the same logical-scope scheme as the local
//! [`ArtifactStore`](super::ArtifactStore): a per-scope BLAKE3 hash directory
//! under `artifacts/`, then the object digest. A scope's signed caller binding
//! therefore authorizes exactly the same digests in either backend. Every
//! request is SigV4-signed, every read is size-bounded and independently
//! re-hashed, and credentials never appear in Debug output.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use rig_reqwest::reqwest::{Client, Method, Response, StatusCode, Url};
use sha2_modern::{Digest, Sha256};

use super::access::ArtifactAccessScope;

const PREFIX: &str = "artifacts/";
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_KEYS: usize = 1_000;
const MAX_PAGES: usize = 8;
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const BRIDGE_THREADS: usize = 4;
const BRIDGE_QUEUE: usize = 16;
const BRIDGE_WAIT: Duration = Duration::from_secs(120);

type Job = Box<dyn FnOnce(&tokio::runtime::Runtime) + Send + 'static>;

struct Bridge {
    sender: std::sync::mpsc::SyncSender<Job>,
}

static BRIDGE: std::sync::LazyLock<Result<Bridge, String>> =
    std::sync::LazyLock::new(Bridge::start);

impl Bridge {
    fn start() -> Result<Self, String> {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<Job>(BRIDGE_QUEUE);
        let receiver = std::sync::Arc::new(std::sync::Mutex::new(receiver));
        for _ in 0..BRIDGE_THREADS {
            let receiver = std::sync::Arc::clone(&receiver);
            std::thread::Builder::new()
                .name("scarlett-s3-bridge".to_owned())
                .spawn(move || {
                    let runtime = match tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(1)
                        .enable_all()
                        .build()
                    {
                        Ok(runtime) => runtime,
                        Err(_) => return,
                    };
                    loop {
                        let job = {
                            let guard = match receiver.lock() {
                                Ok(guard) => guard,
                                Err(_) => return,
                            };
                            guard.recv()
                        };
                        match job {
                            Ok(job) => job(&runtime),
                            Err(_) => return,
                        }
                    }
                })
                .map_err(|error| error.to_string())?;
        }
        Ok(Self { sender })
    }

    fn submit(&self, job: Job) -> Result<(), S3ArtifactError> {
        self.sender
            .send(job)
            .map_err(|_| S3ArtifactError::Transport("S3 artifact bridge stopped".to_owned()))
    }
}

fn bridge() -> Result<&'static Bridge, S3ArtifactError> {
    BRIDGE.as_ref().map_err(|error| {
        S3ArtifactError::Transport(format!("S3 artifact bridge unavailable: {error}"))
    })
}

#[derive(Clone)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

impl fmt::Debug for AwsCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AwsCredentials")
            .field("access_key_id", &"**redacted**")
            .field("secret_access_key", &"**redacted**")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "**redacted**"),
            )
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum S3ArtifactError {
    #[error("S3 artifact request failed: {0}")]
    Transport(String),
    #[error("S3 artifact credentials were rejected")]
    Unauthorized,
    #[error("S3 artifact response was not acceptable: {0}")]
    Unreachable(String),
    #[error("S3 artifact object {0} was not found")]
    NotFound(String),
    #[error("S3 artifact response was larger than the read limit")]
    TooLarge,
    #[error("S3 artifact bytes did not match their digest")]
    DigestMismatch,
    #[error("S3 artifact {0} is missing or invalid")]
    Invalid(&'static str),
}

#[derive(Clone)]
pub struct S3Artifacts {
    client: Client,
    endpoint: Option<String>,
    bucket: String,
    region: String,
    credentials: AwsCredentials,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct S3Object {
    pub key: String,
    pub bytes: u64,
}

impl S3Artifacts {
    pub fn new(
        client: Client,
        endpoint: Option<String>,
        bucket: String,
        region: String,
        credentials: AwsCredentials,
    ) -> Result<Self, S3ArtifactError> {
        let bucket = bucket.trim();
        let region = region.trim();
        if bucket.is_empty() {
            return Err(S3ArtifactError::Invalid("bucket"));
        }
        if region.is_empty() {
            return Err(S3ArtifactError::Invalid("region"));
        }
        if credentials.access_key_id.trim().is_empty()
            || credentials.secret_access_key.trim().is_empty()
        {
            return Err(S3ArtifactError::Invalid("credentials"));
        }
        if let Some(endpoint) = &endpoint {
            parse_endpoint(endpoint, "/")?;
        }
        Ok(Self {
            client,
            endpoint: endpoint.map(|value| value.trim_end_matches('/').to_owned()),
            bucket: bucket.to_owned(),
            region: region.to_owned(),
            credentials,
        })
    }

    pub fn from_parts(
        client: Client,
        endpoint: Option<String>,
        bucket: Option<String>,
        region: Option<String>,
        credentials: Option<AwsCredentials>,
    ) -> Result<Option<Self>, S3ArtifactError> {
        let (Some(bucket), Some(region), Some(credentials)) = (bucket, region, credentials) else {
            return Ok(None);
        };
        Self::new(client, endpoint, bucket, region, credentials).map(Some)
    }

    pub fn from_environment() -> Result<Option<Self>, S3ArtifactError> {
        let variable = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let bucket = variable("SCARLETT_ARTIFACT_S3_BUCKET");
        let region = variable("SCARLETT_ARTIFACT_S3_REGION");
        let endpoint = variable("SCARLETT_ARTIFACT_S3_ENDPOINT");
        if bucket.is_none() && region.is_none() && endpoint.is_none() {
            return Ok(None);
        }
        let credentials = AwsCredentials {
            access_key_id: variable("AWS_ACCESS_KEY_ID")
                .ok_or(S3ArtifactError::Invalid("credentials"))?,
            secret_access_key: variable("AWS_SECRET_ACCESS_KEY")
                .ok_or(S3ArtifactError::Invalid("credentials"))?,
            session_token: variable("AWS_SESSION_TOKEN"),
        };
        Self::from_parts(Client::new(), endpoint, bucket, region, Some(credentials))
    }

    pub async fn verify(&self) -> Result<(), S3ArtifactError> {
        let key = format!("{PREFIX}install-probe/{}", nonce()?);
        let payload = b"scarlett-install-probe";
        self.put_key(&key, payload).await?;
        let checked = async {
            let fetched = self.get_key(&key).await?;
            if fetched != payload {
                return Err(S3ArtifactError::DigestMismatch);
            }
            Ok(())
        }
        .await;
        let cleanup = self.delete_key(&key).await;
        checked.and(cleanup)
    }

    pub async fn put_scoped(
        &self,
        access: &ArtifactAccessScope,
        bytes: &[u8],
    ) -> Result<String, S3ArtifactError> {
        let digest = blake3::hash(bytes).to_hex().to_string();
        let key = scoped_key(access, &digest)?;
        self.put_key(&key, bytes).await?;
        Ok(digest)
    }

    pub async fn get_scoped(
        &self,
        access: &ArtifactAccessScope,
        digest: &str,
    ) -> Result<Vec<u8>, S3ArtifactError> {
        let key = scoped_key(access, digest)?;
        let bytes = self
            .get_key_limited(&key, super::MAX_ARTIFACT_BYTES as u64)
            .await?;
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            return Err(S3ArtifactError::DigestMismatch);
        }
        Ok(bytes)
    }

    pub async fn head_scoped(
        &self,
        access: &ArtifactAccessScope,
        digest: &str,
    ) -> Result<Option<u64>, S3ArtifactError> {
        let key = scoped_key(access, digest)?;
        let request = self.request(Method::HEAD, &key, &BTreeMap::new(), b"")?;
        let response = request.send().await.map_err(transport)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = check_ok(response).await?;
        let bytes = response
            .content_length()
            .ok_or(S3ArtifactError::Invalid("object size"))?;
        if bytes > super::MAX_ARTIFACT_BYTES as u64 {
            return Err(S3ArtifactError::TooLarge);
        }
        Ok(Some(bytes))
    }

    pub async fn list_scoped(
        &self,
        access: &ArtifactAccessScope,
    ) -> Result<Vec<S3Object>, S3ArtifactError> {
        let prefix = scoped_prefix(access)?;
        let mut objects = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = BTreeMap::from([
                ("list-type".to_owned(), "2".to_owned()),
                ("prefix".to_owned(), prefix.clone()),
            ]);
            if let Some(continuation) = &token {
                query.insert("continuation-token".to_owned(), continuation.clone());
            }
            let page = self.list_page(&query).await?;
            objects.extend(page.objects);
            if objects.len() > MAX_KEYS {
                return Err(S3ArtifactError::TooLarge);
            }
            token = page.next;
            if token.is_none() {
                return Ok(objects);
            }
        }
        Err(S3ArtifactError::TooLarge)
    }

    async fn put_key(&self, key: &str, bytes: &[u8]) -> Result<(), S3ArtifactError> {
        let request = self.request(Method::PUT, key, &BTreeMap::new(), bytes)?;
        let response = request.send().await.map_err(transport)?;
        expect_status(response, StatusCode::OK).await
    }

    async fn delete_key(&self, key: &str) -> Result<(), S3ArtifactError> {
        let request = self.request(Method::DELETE, key, &BTreeMap::new(), b"")?;
        let response = request.send().await.map_err(transport)?;
        expect_status(response, StatusCode::NO_CONTENT).await
    }

    async fn get_key(&self, key: &str) -> Result<Vec<u8>, S3ArtifactError> {
        self.get_key_limited(key, MAX_RESPONSE as u64).await
    }

    async fn get_key_limited(&self, key: &str, limit: u64) -> Result<Vec<u8>, S3ArtifactError> {
        let request = self.request(Method::GET, key, &BTreeMap::new(), b"")?;
        let response = request.send().await.map_err(transport)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(S3ArtifactError::NotFound(key.to_owned()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit)
        {
            return Err(S3ArtifactError::TooLarge);
        }
        let response = check_ok(response).await?;
        let bytes = tokio::time::timeout(TIMEOUT, response.bytes())
            .await
            .map_err(|_| S3ArtifactError::Transport("S3 artifact read timed out".to_owned()))?
            .map_err(transport)?;
        if bytes.len() as u64 > limit {
            return Err(S3ArtifactError::TooLarge);
        }
        Ok(bytes.to_vec())
    }

    async fn list_page(
        &self,
        query: &BTreeMap<String, String>,
    ) -> Result<ListPage, S3ArtifactError> {
        let request = self.request(Method::GET, "", query, b"")?;
        let response = request.send().await.map_err(transport)?;
        let response = check_ok(response).await?;
        let text = tokio::time::timeout(TIMEOUT, response.text())
            .await
            .map_err(|_| S3ArtifactError::Transport("S3 artifact listing timed out".to_owned()))?
            .map_err(transport)?;
        if text.len() > MAX_RESPONSE {
            return Err(S3ArtifactError::TooLarge);
        }
        parse_listing(&text)
    }

    fn request(
        &self,
        method: Method,
        key: &str,
        query: &BTreeMap<String, String>,
        payload: &[u8],
    ) -> Result<rig_reqwest::reqwest::RequestBuilder, S3ArtifactError> {
        let (url, host) = self.url(key, query)?;
        let payload_hash = if payload.is_empty() {
            EMPTY_HASH.to_owned()
        } else {
            hex_lower(&Sha256::digest(payload))
        };
        let now = chrono::Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date = now.format("%Y%m%d").to_string();
        let mut headers = BTreeMap::from([
            ("host".to_owned(), host),
            ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
            ("x-amz-date".to_owned(), amz_date.clone()),
        ]);
        if let Some(token) = &self.credentials.session_token {
            headers.insert("x-amz-security-token".to_owned(), token.clone());
        }
        let canonical_headers = headers
            .iter()
            .map(|(name, value)| format!("{name}:{}\n", value.trim()))
            .collect::<String>();
        let signed_headers = headers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(";");
        let canonical = format!(
            "{}\n{}\n{}\n{canonical_headers}\n{signed_headers}\n{payload_hash}",
            method.as_str(),
            url.path(),
            canonical_query(query)
        );
        let scope = format!("{date}/{}/s3/aws4_request", self.region);
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            hex_lower(&Sha256::digest(canonical.as_bytes()))
        );
        let signing = signing_key(&self.credentials.secret_access_key, &date, &self.region)?;
        let signature = hex_lower(&hmac_sha256(&signing, to_sign.as_bytes())?);
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.credentials.access_key_id
        );
        let mut request = self
            .client
            .request(method, url)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header("authorization", authorization)
            .timeout(TIMEOUT);
        for (name, value) in &headers {
            if name != "host" {
                request = request.header(name, value);
            }
        }
        if !payload.is_empty() {
            request = request.body(payload.to_vec());
        }
        Ok(request)
    }

    fn url(
        &self,
        key: &str,
        query: &BTreeMap<String, String>,
    ) -> Result<(Url, String), S3ArtifactError> {
        let path = key
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(encode_segment)
            .collect::<Vec<_>>()
            .join("/");
        let path = if path.is_empty() {
            String::new()
        } else {
            format!("/{path}")
        };
        let (base, host) = match &self.endpoint {
            Some(endpoint) => {
                let host = endpoint_host(endpoint)?;
                (format!("{endpoint}/{}", self.bucket), host)
            }
            None => {
                let host = format!("{}.s3.{}.amazonaws.com", self.bucket, self.region);
                (format!("https://{host}"), host)
            }
        };
        let url = parse_endpoint(&base, &path)?;
        let query_string = canonical_query(query);
        let url = if query_string.is_empty() {
            url
        } else {
            parse_endpoint(&url.to_string(), &format!("?{query_string}"))?
        };
        Ok((url, host))
    }
}

struct ListPage {
    objects: Vec<S3Object>,
    next: Option<String>,
}

fn scoped_prefix(access: &ArtifactAccessScope) -> Result<String, S3ArtifactError> {
    Ok(format!("{PREFIX}{}/", access.directory()))
}

fn scoped_key(access: &ArtifactAccessScope, digest: &str) -> Result<String, S3ArtifactError> {
    super::validate_digest(digest).map_err(|_| S3ArtifactError::Invalid("digest"))?;
    Ok(format!("{}{digest}", scoped_prefix(access)?))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push_str(&format!("{byte:02x}"));
    }
    encoded
}

fn endpoint_host(endpoint: &str) -> Result<String, S3ArtifactError> {
    let url = parse_endpoint(endpoint, "/")?;
    let mut host = url.host_str().unwrap_or_default().to_owned();
    if let Some(port) = url.port() {
        host = format!("{host}:{port}");
    }
    Ok(host)
}

fn encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn canonical_query(query: &BTreeMap<String, String>) -> String {
    query
        .iter()
        .map(|(name, value)| format!("{}={}", encode_segment(name), encode_segment(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn parse_listing(text: &str) -> Result<ListPage, S3ArtifactError> {
    let mut objects = Vec::new();
    let mut rest = text;
    while let Some((key, after_key)) = xml_value(rest, "Key") {
        let (size, after_size) = xml_value(after_key, "Size").ok_or_else(|| {
            S3ArtifactError::Transport("S3 artifact listing was malformed".to_owned())
        })?;
        let size = size.parse::<u64>().map_err(|_| {
            S3ArtifactError::Transport("S3 artifact listing was malformed".to_owned())
        })?;
        objects.push(S3Object {
            key: key.to_owned(),
            bytes: size,
        });
        rest = after_size;
    }
    let next = xml_value(text, "NextContinuationToken").map(|(token, _)| token.to_owned());
    Ok(ListPage { objects, next })
}

fn xml_value<'a>(text: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some((&text[start..end], &text[end + close.len()..]))
}

fn parse_endpoint(base: &str, path: &str) -> Result<Url, S3ArtifactError> {
    let base = base.trim_end_matches('/');
    let url = Url::parse(&format!("{base}{path}")).map_err(|error| {
        S3ArtifactError::Transport(format!("S3 artifact endpoint is invalid: {error}"))
    })?;
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(S3ArtifactError::Transport(format!(
                "S3 artifact endpoint must use http or https, got {other}"
            )));
        }
    }
    if url.host_str().is_none() {
        return Err(S3ArtifactError::Invalid("endpoint"));
    }
    Ok(url)
}

async fn expect_status(response: Response, expected: StatusCode) -> Result<(), S3ArtifactError> {
    if response.status() == expected {
        return Ok(());
    }
    check_ok(response).await?;
    Ok(())
}

async fn check_ok(response: Response) -> Result<Response, S3ArtifactError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status == StatusCode::NOT_FOUND {
        return Err(S3ArtifactError::NotFound(String::new()));
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(S3ArtifactError::Unauthorized);
    }
    if status.is_client_error() {
        let body = response
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(512)
            .collect::<String>();
        return Err(S3ArtifactError::Unreachable(body));
    }
    Err(S3ArtifactError::Transport(format!(
        "S3 artifact request returned {status}"
    )))
}

fn transport(error: impl std::fmt::Display) -> S3ArtifactError {
    S3ArtifactError::Transport(error.to_string())
}

pub(crate) fn run_bounded<T, F>(future: F) -> std::io::Result<T>
where
    T: Send + 'static,
    F: Future<Output = Result<T, S3ArtifactError>> + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let job: Job = Box::new(move |runtime| {
        let _ = sender.send(runtime.block_on(future));
    });
    let wait = move || {
        bridge()?.submit(job)?;
        receiver
            .recv_timeout(BRIDGE_WAIT)
            .map_err(|_| S3ArtifactError::Transport("S3 artifact request timed out".to_owned()))
    };
    let received = match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        Ok(_) => {
            return Err(io::Error::other(
                "synchronous S3 artifact calls require a blocking thread or a multi-thread Tokio runtime",
            ));
        }
        Err(_) => wait(),
    };
    received.and_then(|result| result).map_err(io_error)
}

fn io_error(error: S3ArtifactError) -> std::io::Error {
    let kind = match &error {
        S3ArtifactError::NotFound(_) => std::io::ErrorKind::NotFound,
        S3ArtifactError::Unauthorized => std::io::ErrorKind::PermissionDenied,
        S3ArtifactError::DigestMismatch | S3ArtifactError::TooLarge => {
            std::io::ErrorKind::InvalidData
        }
        S3ArtifactError::Invalid(_) => std::io::ErrorKind::InvalidInput,
        S3ArtifactError::Transport(_) | S3ArtifactError::Unreachable(_) => {
            std::io::ErrorKind::NotConnected
        }
    };
    std::io::Error::new(kind, error.to_string())
}

fn nonce() -> Result<String, S3ArtifactError> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| S3ArtifactError::Transport("S3 artifact probe failed".to_owned()))?;
    Ok(hex_lower(&bytes))
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Result<Vec<u8>, S3ArtifactError> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key).map_err(|_| S3ArtifactError::Invalid("credentials"))?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn signing_key(secret: &str, date: &str, region: &str) -> Result<Vec<u8>, S3ArtifactError> {
    let date_key = hmac_sha256(format!("AWS4{secret}").as_bytes(), date.as_bytes())?;
    let region_key = hmac_sha256(&date_key, region.as_bytes())?;
    let service_key = hmac_sha256(&region_key, b"s3")?;
    hmac_sha256(&service_key, b"aws4_request")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(tenant: &str, resource: &str) -> ArtifactAccessScope {
        ArtifactAccessScope::new(tenant, resource).expect("valid scope")
    }

    #[test]
    fn run_bounded_maps_remote_errors_to_io_kinds() {
        let missing =
            run_bounded(async { Err::<(), _>(S3ArtifactError::NotFound("k".to_owned())) });
        assert_eq!(
            missing.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        let denied = run_bounded(async { Err::<(), _>(S3ArtifactError::Unauthorized) });
        assert_eq!(
            denied.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::PermissionDenied)
        );
        let corrupt = run_bounded(async { Err::<(), _>(S3ArtifactError::DigestMismatch) });
        assert_eq!(
            corrupt.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::InvalidData)
        );
        let stored = run_bounded(async { Ok::<_, S3ArtifactError>(7_u64) });
        assert_eq!(stored.expect("bounded call"), 7);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_bounded_offloads_from_an_active_tokio_runtime() {
        let result = run_bounded(async { Ok::<_, S3ArtifactError>("bytes".to_owned()) });
        assert_eq!(result.expect("bounded call"), "bytes");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_bounded_offloads_from_a_spawned_multi_thread_task() {
        let result = tokio::spawn(async {
            run_bounded(async { Ok::<_, S3ArtifactError>("bytes".to_owned()) })
        })
        .await
        .expect("spawned task");
        assert_eq!(result.expect("bounded call"), "bytes");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_bounded_offloads_from_a_spawn_blocking_task() {
        let result = tokio::task::spawn_blocking(|| {
            run_bounded(async { Ok::<_, S3ArtifactError>("bytes".to_owned()) })
        })
        .await
        .expect("spawn_blocking task");
        assert_eq!(result.expect("bounded call"), "bytes");
    }

    #[test]
    fn run_bounded_allows_a_multi_thread_runtime_block_on_caller() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("multi-thread runtime");
        let result = runtime.block_on(async {
            run_bounded(async { Ok::<_, S3ArtifactError>("bytes".to_owned()) })
        });
        assert_eq!(result.expect("bounded call"), "bytes");
    }

    #[tokio::test]
    async fn run_bounded_rejects_blocking_a_current_thread_runtime() {
        let result = run_bounded(async { Ok::<_, S3ArtifactError>("bytes".to_owned()) });
        let error = result.err().expect("current-thread runtime must not block");
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(error.to_string().contains("multi-thread Tokio runtime"));
    }

    #[test]
    fn run_bounded_uses_the_shared_bridge_workers() {
        let worker = run_bounded(async {
            Ok::<_, S3ArtifactError>(std::thread::current().name().map(str::to_owned))
        })
        .expect("bridge call");
        assert_eq!(worker.as_deref(), Some("scarlett-s3-bridge"));
    }

    #[test]
    fn run_bounded_handles_concurrent_callers_on_bounded_workers() {
        let callers: Vec<_> = (0..8)
            .map(|index| {
                std::thread::spawn(move || {
                    (0..4)
                        .map(|_| {
                            run_bounded(async move { Ok::<_, S3ArtifactError>(index * 4) })
                                .expect("bounded call")
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for caller in callers {
            let values = caller.join().expect("caller thread");
            assert_eq!(values.len(), 4);
        }
    }

    #[test]
    fn scoped_keys_mirror_the_local_store_layout() {
        let access = scope("tenant-1", "repo-1");
        let digest = blake3::hash(b"bytes").to_hex().to_string();
        assert_eq!(
            scoped_key(&access, &digest).expect("valid digest"),
            format!("artifacts/{}/{digest}", access.directory())
        );
        assert_eq!(access.directory().len(), 64);
    }

    #[test]
    fn scoped_key_rejects_foreign_digests() {
        assert_eq!(
            scoped_key(&scope("t", "r"), "../escape")
                .err()
                .map(|error| error.to_string()),
            Some("S3 artifact digest is missing or invalid".to_owned())
        );
        assert_eq!(
            scoped_key(&scope("t", "r"), "zzzz")
                .err()
                .map(|error| error.to_string()),
            Some("S3 artifact digest is missing or invalid".to_owned())
        );
        let digest = blake3::hash(b"bytes").to_hex().to_string();
        let key = scoped_key(&scope("t", "r"), &digest).expect("valid digest");
        assert!(key.starts_with("artifacts/"));
        assert!(key.ends_with(&digest));
    }

    #[test]
    fn new_rejects_incomplete_configuration() {
        let client = Client::new();
        let credentials = AwsCredentials {
            access_key_id: "key".to_owned(),
            secret_access_key: "secret".to_owned(),
            session_token: None,
        };
        assert!(matches!(
            S3Artifacts::new(
                client.clone(),
                None,
                "  ".to_owned(),
                "us-east-1".to_owned(),
                credentials.clone()
            ),
            Err(S3ArtifactError::Invalid("bucket"))
        ));
        assert!(matches!(
            S3Artifacts::new(
                client.clone(),
                None,
                "bucket".to_owned(),
                String::new(),
                credentials.clone()
            ),
            Err(S3ArtifactError::Invalid("region"))
        ));
        assert!(matches!(
            S3Artifacts::new(
                client.clone(),
                None,
                "bucket".to_owned(),
                "us-east-1".to_owned(),
                AwsCredentials {
                    access_key_id: String::new(),
                    secret_access_key: "secret".to_owned(),
                    session_token: None,
                }
            ),
            Err(S3ArtifactError::Invalid("credentials"))
        ));
        assert!(matches!(
            S3Artifacts::new(
                client,
                Some("ftp://example.invalid".to_owned()),
                "bucket".to_owned(),
                "us-east-1".to_owned(),
                credentials,
            ),
            Err(S3ArtifactError::Transport(_))
        ));
    }

    #[test]
    fn credentials_debug_never_exposes_secrets() {
        let credentials = AwsCredentials {
            access_key_id: "AKIA-example".to_owned(),
            secret_access_key: String::from("unit-test-material-123"),
            session_token: Some("fixture-session-material".to_owned()),
        };
        let rendered = format!("{credentials:?}");
        assert!(!rendered.contains("unit-test-material-123"));
        assert!(!rendered.contains("fixture-session-material"));
        assert!(!rendered.contains("AKIA-example"));
        assert_eq!(rendered.matches("**redacted**").count(), 3);
    }

    #[test]
    fn listing_parse_reads_keys_sizes_and_continuation() {
        let page = parse_listing(
            "<ListBucketResult><Contents><Key>artifacts/aa/01</Key><Size>12</Size></Contents>\
             <Contents><Key>artifacts/aa/02</Key><Size>0</Size></Contents>\
             <NextContinuationToken>tok-1</NextContinuationToken></ListBucketResult>",
        )
        .expect("valid listing");
        assert_eq!(page.objects.len(), 2);
        assert_eq!(page.objects[0].key, "artifacts/aa/01");
        assert_eq!(page.objects[0].bytes, 12);
        assert_eq!(page.next.as_deref(), Some("tok-1"));
        let empty = parse_listing("<ListBucketResult></ListBucketResult>").expect("empty");
        assert!(empty.objects.is_empty());
        assert!(empty.next.is_none());
        assert!(
            parse_listing("<ListBucketResult><Contents><Key>k</Key></Contents></ListBucketResult>")
                .is_err()
        );
    }

    #[test]
    fn canonical_query_is_url_encoded_in_order() {
        let query = BTreeMap::from([
            ("prefix".to_owned(), "artifacts/".to_owned()),
            ("list-type".to_owned(), "2".to_owned()),
        ]);
        assert_eq!(canonical_query(&query), "list-type=2&prefix=artifacts%2F");
    }
}
