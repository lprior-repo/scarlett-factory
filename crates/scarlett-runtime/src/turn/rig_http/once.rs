//! Bounded single-shot native Responses transport.
//!
//! One instance issues exactly one POST per [`ResponsesOnce::send`]:
//! redirects are never followed (a 307 arrives as a receipt), retries are
//! never made, and the terminal payload is read through a chunk-bounded
//! fold for every status, success and failure alike.
//!
//! Isolation from the legacy path: [`crate::turn::rig_http::RigHttp::send_raw`]
//! buffers whole bodies without a byte limit, lets rig-core conflate every
//! non-2xx status with `InvalidStatusCodeWithDetails`, and applies no
//! per-request deadline. rig-core's `HttpClientExt::send` cannot express a
//! body size cap or a per-request read deadline, so the simplest compatible
//! boundary is the same reqwest crate the legacy path already uses (via the
//! `rig_reqwest` re-export; one reqwest 0.13.5 instance resolves the
//! lockfile) driven directly: `Client::execute` plus a `bytes_stream` fold
//! bounded by [`MAX_ONCE_BODY_BYTES`] under tokio deadlines.
//!
//! Error taxonomy: [`OnceError::Build`] is the known pre-I/O class (URL,
//! header, or payload assembly failed before a packet left the process).
//! Every other variant is post-I/O: ambiguous transport failure, framing
//! malformed payload, deadline expiry, or oversize. JSON parsing of the
//! terminal payload belongs to a separate consumer. Bodies and credentials
//! are never logged; reqwest error text is redacted of URL credentials.

use std::fmt::{self, Display, Formatter};
use std::time::Duration;

use bytes::Bytes;
use futures_util::TryStreamExt;
use http::HeaderMap;
use rig_reqwest::reqwest;
use tokio::time;

use crate::turn::FactoryError;
use crate::turn::http_endpoint::redacted_reqwest_error;

/// Responses API path used by every native Responses caller in this crate.
pub const RESPONSES_PATH: &str = "/v1/responses";

/// Hard ceiling on terminal payload bytes read per request, any status.
pub const MAX_ONCE_BODY_BYTES: usize = 4 * 1024 * 1024;

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(120);

/// Typed outcome of one bounded Responses exchange.
#[derive(Debug)]
pub enum OnceError {
    /// Known pre-I/O failure: nothing left the process.
    Build(String),
    /// Ambiguous post-I/O transport failure reported by reqwest.
    Transport(String),
    /// The terminal response was malformed at the HTTP framing level.
    MalformedPayload(String),
    /// A stage deadline fired; a partial exchange is never a success.
    Timeout(&'static str),
    /// The bounded body read exceeded its limit.
    Oversize { limit_bytes: usize },
    /// Allocation failed after an upstream exchange could already have run.
    BufferUnavailable,
}

impl Display for OnceError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Build(message) => write!(formatter, "responses once build: {message}"),
            Self::Transport(message) => write!(formatter, "responses once transport: {message}"),
            Self::MalformedPayload(message) => {
                write!(formatter, "responses once malformed payload: {message}")
            }
            Self::Timeout(stage) => write!(formatter, "responses once {stage} timed out"),
            Self::Oversize { limit_bytes } => {
                write!(
                    formatter,
                    "responses once payload exceeds {limit_bytes} bytes"
                )
            }
            Self::BufferUnavailable => {
                formatter.write_str("responses once payload buffer unavailable")
            }
        }
    }
}

impl std::error::Error for OnceError {}

impl From<OnceError> for FactoryError {
    fn from(error: OnceError) -> Self {
        FactoryError::new(error.to_string())
    }
}

/// Bounded receipt of one Responses POST: status, response headers, and at
/// most [`MAX_ONCE_BODY_BYTES`] of terminal payload, whatever the status was.
pub struct OnceResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl fmt::Debug for OnceResponse {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OnceResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Reusable single-request Responses transport: no redirect following, no
/// retry, bounded body reads, typed pre-I/O versus post-I/O failures.
#[derive(Clone)]
pub struct ResponsesOnce {
    client: reqwest::Client,
    url: reqwest::Url,
    headers_timeout: Duration,
    body_timeout: Duration,
}

impl ResponsesOnce {
    /// Builds the primitive for `base_url` with default stage deadlines.
    /// URL parsing is a known pre-I/O build failure: reported as such
    /// before any packet can leave.
    pub fn new(base_url: &str) -> Result<Self, OnceError> {
        Self::with_timeouts(
            base_url,
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_HEADERS_TIMEOUT,
            DEFAULT_BODY_TIMEOUT,
        )
    }

    /// Builds the primitive with explicit stage deadlines.
    pub fn with_timeouts(
        base_url: &str,
        connect_timeout: Duration,
        headers_timeout: Duration,
        body_timeout: Duration,
    ) -> Result<Self, OnceError> {
        let mut url = reqwest::Url::parse(base_url)
            .map_err(|_| OnceError::Build("invalid Responses endpoint URL".to_owned()))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(OnceError::Build(
                "invalid Responses endpoint URL".to_owned(),
            ));
        }
        let path = format!("{}{RESPONSES_PATH}", url.path().trim_end_matches('/'));
        url.set_path(&path);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .gzip(true)
            .deflate(true)
            .connect_timeout(connect_timeout)
            .read_timeout(body_timeout)
            .build()
            .map_err(|error| OnceError::Build(format!("client: {error}")))?;
        Ok(Self {
            client,
            url,
            headers_timeout,
            body_timeout,
        })
    }

    /// One native Responses POST: bearer key, JSON payload, JSON receipt.
    pub async fn send_json(
        &self,
        api_key: &str,
        payload: &serde_json::Value,
    ) -> Result<OnceResponse, OnceError> {
        let body = serde_json::to_vec(payload)
            .map_err(|error| OnceError::Build(format!("payload serialization: {error}")))?;
        let mut authorization =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {api_key}"))
                .map_err(|error| OnceError::Build(format!("authorization header: {error}")))?;
        authorization.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::AUTHORIZATION, authorization);
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        self.send(headers, Bytes::from(body)).await
    }

    /// One bounded POST with caller-chosen headers and raw bytes.
    pub async fn send(&self, headers: HeaderMap, body: Bytes) -> Result<OnceResponse, OnceError> {
        let request = self
            .client
            .post(self.url.clone())
            .headers(headers)
            .body(body)
            .build()
            .map_err(|error| OnceError::Build(redacted_reqwest_error(&error)))?;
        let response = self.execute(request).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = self.read_bounded(response).await?;
        Ok(OnceResponse {
            status,
            headers,
            body,
        })
    }

    async fn execute(&self, request: reqwest::Request) -> Result<reqwest::Response, OnceError> {
        match time::timeout(self.headers_timeout, self.client.execute(request)).await {
            Err(_) => Err(OnceError::Timeout("response headers")),
            Ok(Err(error)) => Err(classify(&error, "response headers")),
            Ok(Ok(response)) => Ok(response),
        }
    }

    async fn read_bounded(&self, response: reqwest::Response) -> Result<Bytes, OnceError> {
        if let Some(declared) = response.content_length()
            && declared > MAX_ONCE_BODY_BYTES as u64
        {
            return Err(OnceError::Oversize {
                limit_bytes: MAX_ONCE_BODY_BYTES,
            });
        }
        let capacity = response
            .content_length()
            .and_then(|declared| usize::try_from(declared).ok())
            .unwrap_or(0)
            .min(MAX_ONCE_BODY_BYTES);
        let mut body = Vec::new();
        body.try_reserve_exact(capacity)
            .map_err(|_| OnceError::BufferUnavailable)?;
        let folded = time::timeout(
            self.body_timeout,
            response
                .bytes_stream()
                .map_err(|error| classify(&error, "response body"))
                .try_fold(body, accumulate_chunk),
        );
        match folded.await {
            Err(_) => Err(OnceError::Timeout("response body")),
            Ok(Err(error)) => Err(error),
            Ok(Ok(body)) => Ok(Bytes::from(body)),
        }
    }
}

async fn accumulate_chunk(mut body: Vec<u8>, chunk: Bytes) -> Result<Vec<u8>, OnceError> {
    let next_len = body
        .len()
        .checked_add(chunk.len())
        .ok_or(OnceError::Oversize {
            limit_bytes: MAX_ONCE_BODY_BYTES,
        })?;
    if next_len > MAX_ONCE_BODY_BYTES {
        return Err(OnceError::Oversize {
            limit_bytes: MAX_ONCE_BODY_BYTES,
        });
    }
    body.try_reserve(chunk.len())
        .map_err(|_| OnceError::BufferUnavailable)?;
    body.extend_from_slice(&chunk);
    Ok(body)
}

fn classify(error: &reqwest::Error, stage: &'static str) -> OnceError {
    let redacted = redacted_reqwest_error(error);
    if error.is_timeout() {
        OnceError::Timeout(stage)
    } else if error.is_decode() {
        OnceError::MalformedPayload(redacted)
    } else {
        OnceError::Transport(redacted)
    }
}

#[cfg(test)]
#[path = "once_tests.rs"]
mod tests;
