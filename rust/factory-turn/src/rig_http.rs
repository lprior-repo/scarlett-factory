use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http::{HeaderMap, Request};
use rig_core::http_client::{Error as HttpError, HttpClientExt};
use rig_reqwest::ReqwestClient;
use rig_reqwest::reqwest;

use crate::FactoryError;
pub use crate::provider::BodyStream;
use crate::provider::{
    AsyncProvider, Provider, ProviderReply, StreamedReply, StreamingProvider, WireRequest,
};

/// A streamed reply. The body is not read; the caller polls it.
pub struct StreamReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: BodyStream,
}

/// A whole reply: status, headers and the undecoded body bytes.
pub struct RawReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// The async Rig transport. Owns no runtime, so it is safe to use and drop inside async code.
#[derive(Clone)]
pub struct RigHttp {
    base_url: String,
    client: ReqwestClient,
}

impl RigHttp {
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// A transport that sends what the original's `fetch` sends: the headers undici adds to every
    /// request, and fetch's redirect rules (up to 20 hops; 301/302 turn a POST into a GET, 307/308
    /// keep method and body). Callers add the provider's `user-agent` and auth headers themselves.
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::limited(20))
            .referer(false)
            .retry(reqwest::retry::never())
            .gzip(true)
            .deflate(true)
            .default_headers(fetch_default_headers())
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            base_url: base_url.into(),
            client: ReqwestClient::from(http),
        })
    }

    /// Sends `request` and waits for the whole reply. A non-success status is a reply, not an error.
    pub async fn send_raw(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        let http_request = self.build(request)?;
        match self.client.send(http_request).await {
            Ok(response) => {
                let (parts, lazy) = response.into_parts();
                let body = lazy
                    .await
                    .map_err(|error| FactoryError::new(error.to_string()))?;
                Ok(RawReply {
                    status: parts.status.as_u16(),
                    headers: parts.headers,
                    body,
                })
            }
            Err(HttpError::InvalidStatusCodeWithDetails {
                status,
                headers,
                body,
                ..
            }) => Ok(RawReply {
                status: status.as_u16(),
                headers,
                body: Bytes::from(body),
            }),
            Err(error) => Err(FactoryError::new(error.to_string())),
        }
    }

    /// Sends `request` as a streamed exchange; the body streams as the provider sends it.
    /// A non-success status comes back as the reply, its body as one chunk.
    pub async fn send_stream(&self, request: &WireRequest) -> Result<StreamReply, FactoryError> {
        let http_request = self.build(request)?;
        match self.client.send_streaming(http_request).await {
            Ok(response) => {
                let (parts, body) = response.into_parts();
                Ok(StreamReply {
                    status: parts.status.as_u16(),
                    headers: parts.headers,
                    body: Box::pin(
                        body.map(|chunk| {
                            chunk.map_err(|error| FactoryError::new(error.to_string()))
                        }),
                    ),
                })
            }
            Err(HttpError::InvalidStatusCodeWithDetails {
                status,
                headers,
                body,
                ..
            }) => Ok(StreamReply {
                status: status.as_u16(),
                headers,
                body: Box::pin(stream::once(async move { Ok(Bytes::from(body)) })),
            }),
            Err(error) => Err(FactoryError::new(error.to_string())),
        }
    }

    fn build(&self, request: &WireRequest) -> Result<Request<Bytes>, FactoryError> {
        let body = serde_json::to_vec(&request.body)
            .map_err(|error| FactoryError::new(error.to_string()))?;
        let mut builder = Request::post(format!("{}{}", self.base_url, request.path));
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder
            .body(Bytes::from(body))
            .map_err(|error| FactoryError::new(error.to_string()))
    }
}

/// The headers undici's `fetch` sends on every request, as the original's fixture log records them.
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

/// The synchronous [`Provider`] driver. Owns a runtime; must not be dropped inside async code.
pub struct RigProvider {
    http: RigHttp,
    runtime: tokio::runtime::Runtime,
}

impl RigProvider {
    /// The base URL every request is posted under.
    pub fn base_url(&self) -> &str {
        self.http.base_url()
    }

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

    /// Sends `request` and waits for the whole reply, driving the owned runtime.
    pub fn send_raw_blocking(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        self.runtime.block_on(self.http.send_raw(request))
    }
}

fn parse_json(bytes: &[u8]) -> Result<serde_json::Value, FactoryError> {
    serde_json::from_slice(bytes).map_err(|error| FactoryError::new(error.to_string()))
}

impl Provider for RigProvider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let reply = self.runtime.block_on(self.http.send_raw(request))?;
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
