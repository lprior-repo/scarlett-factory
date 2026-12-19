use std::time::Duration;

use bytes::Bytes;
use futures_util::TryStreamExt;
use http::HeaderMap;
use rig_reqwest::reqwest;
use tokio::time;

use crate::turn::FactoryError;
use crate::turn::http_endpoint::redacted_reqwest_error;
pub use crate::turn::provider::BodyStream;

mod bounded;
pub mod once;
use crate::turn::provider::{
    AsyncProvider, Provider, ProviderReply, StreamedReply, StreamingProvider, WireRequest,
};
use bounded::{BoundedError, BoundedStream, MAX_BODY_BYTES, classify, oversize, read_bounded};
pub use once::{OnceError, OnceResponse, RESPONSES_PATH, ResponsesOnce};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Streaming replies send headers before the first token, so a short wait.
const DEFAULT_STREAM_HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
/// Buffered replies send headers only after the whole generation finished.
const DEFAULT_BUFFERED_HEADERS_TIMEOUT: Duration = Duration::from_secs(600);
const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(120);

pub struct StreamReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: BodyStream,
}

pub struct RawReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

#[derive(Clone)]
pub struct RigHttp {
    base_url: String,
    client: reqwest::Client,
    stream_headers_timeout: Duration,
    buffered_headers_timeout: Duration,
    body_timeout: Duration,
}

fn base_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .referer(false)
        .retry(reqwest::retry::never())
        .gzip(true)
        .deflate(true)
}

impl RigHttp {
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        Self::with_stage_timeouts(
            base_url,
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_STREAM_HEADERS_TIMEOUT,
            DEFAULT_BUFFERED_HEADERS_TIMEOUT,
            DEFAULT_BODY_TIMEOUT,
        )
    }

    /// One explicit header deadline for both buffered and streaming sends.
    pub fn with_timeouts(
        base_url: impl Into<String>,
        connect_timeout: Duration,
        headers_timeout: Duration,
        body_timeout: Duration,
    ) -> Result<Self, FactoryError> {
        Self::with_stage_timeouts(
            base_url,
            connect_timeout,
            headers_timeout,
            headers_timeout,
            body_timeout,
        )
    }

    /// Separate header deadlines per mode. The body deadline is total and is
    /// enforced by [`read_bounded`] / [`BoundedStream`] only: reqwest's client
    /// `read_timeout` also covers the wait for response headers, so setting it
    /// would silently cap `buffered_headers_timeout` at the body deadline.
    pub fn with_stage_timeouts(
        base_url: impl Into<String>,
        connect_timeout: Duration,
        stream_headers_timeout: Duration,
        buffered_headers_timeout: Duration,
        body_timeout: Duration,
    ) -> Result<Self, FactoryError> {
        let client = base_client_builder()
            .redirect(reqwest::redirect::Policy::limited(20))
            .default_headers(fetch_default_headers())
            .connect_timeout(connect_timeout)
            .build()
            .map_err(|error| FactoryError::new(format!("rig http client: {error}")))?;
        Ok(Self {
            base_url: base_url.into(),
            client,
            stream_headers_timeout,
            buffered_headers_timeout,
            body_timeout,
        })
    }

    pub async fn send_raw(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        let response = self.execute(request, self.buffered_headers_timeout).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = read_bounded(response, MAX_BODY_BYTES, self.body_timeout).await?;
        Ok(RawReply {
            status,
            headers,
            body,
        })
    }

    pub async fn send_stream(&self, request: &WireRequest) -> Result<StreamReply, FactoryError> {
        let response = self.execute(request, self.stream_headers_timeout).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        if let Some(declared) = response.content_length()
            && declared > MAX_BODY_BYTES as u64
        {
            return Err(FactoryError::from(oversize(MAX_BODY_BYTES)));
        }
        let inner: BodyStream = Box::pin(
            response
                .bytes_stream()
                .map_err(|error| FactoryError::from(classify(&error, "response body"))),
        );
        let bounded = BoundedStream::new(inner, MAX_BODY_BYTES, self.body_timeout);
        let body: BodyStream = Box::pin(bounded);
        Ok(StreamReply {
            status,
            headers,
            body,
        })
    }

    async fn execute(
        &self,
        request: &WireRequest,
        headers_timeout: Duration,
    ) -> Result<reqwest::Response, FactoryError> {
        let request = self.build(request)?;
        match time::timeout(headers_timeout, self.client.execute(request)).await {
            Err(_) => Err(FactoryError::from(BoundedError::Timeout(
                "response headers",
            ))),
            Ok(Err(error)) => Err(FactoryError::from(classify(&error, "response headers"))),
            Ok(Ok(response)) => Ok(response),
        }
    }

    fn build(&self, request: &WireRequest) -> Result<reqwest::Request, FactoryError> {
        let body = serde_json::to_vec(&request.body)
            .map_err(|error| FactoryError::new(format!("rig http payload: {error}")))?;
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let name = http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| FactoryError::new(format!("rig http header: {error}")))?;
            let value = http::HeaderValue::from_bytes(value.as_bytes())
                .map_err(|error| FactoryError::new(format!("rig http header: {error}")))?;
            headers.insert(name, value);
        }
        self.client
            .post(format!("{}{}", self.base_url, request.path))
            .headers(headers)
            .body(Bytes::from(body))
            .build()
            .map_err(|error| BoundedError::Build(redacted_reqwest_error(&error).to_string()).into())
    }
}

fn fetch_default_headers() -> HeaderMap {
    [
        ("accept", "*/*"),
        ("accept-encoding", "gzip, deflate"),
        ("accept-language", "*"),
        ("connection", "keep-alive"),
        ("sec-fetch-mode", "cors"),
    ]
    .into_iter()
    .map(|(name, value)| {
        (
            http::HeaderName::from_static(name),
            http::HeaderValue::from_static(value),
        )
    })
    .collect()
}

pub struct RigProvider {
    http: RigHttp,
    runtime: tokio::runtime::Runtime,
}

impl RigProvider {
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            http: RigHttp::new(base_url)?,
            runtime,
        })
    }

    pub fn send_raw_blocking(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        self.runtime.block_on(self.http.send_raw(request))
    }
}

fn parse_json(bytes: &[u8]) -> Result<serde_json::Value, FactoryError> {
    serde_json::from_slice(bytes).map_err(|error| FactoryError::new(error.to_string()))
}

impl Provider for RigProvider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let reply = self.send_raw_blocking(request)?;
        Ok(ProviderReply {
            status: reply.status,
            body: parse_json(&reply.body)?,
            raw: String::from_utf8_lossy(&reply.body).into_owned(),
        })
    }
}

impl AsyncProvider for RigHttp {
    async fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let reply = self.send_raw(request).await?;
        Ok(ProviderReply {
            status: reply.status,
            body: parse_json(&reply.body)?,
            raw: String::from_utf8_lossy(&reply.body).into_owned(),
        })
    }
}

impl StreamingProvider for RigHttp {
    async fn send_stream(&self, request: &WireRequest) -> Result<StreamedReply, FactoryError> {
        let reply = RigHttp::send_stream(self, request).await?;
        Ok(StreamedReply {
            status: reply.status,
            body: reply.body,
        })
    }
}
